//! `gnoblin-sdkgen`: the Rust SDK, its C header and the reference, generated from one description.
//!
//! The sources of truth are the schema catalog and the two ABI crates; [`SdkSpec`] is what they add up to, and a [`Target`]
//! turns a spec into files. Three call sites render it:
//!
//! | call site                                  | when                | what it does                                                            |
//! | ------------------------------------------ | ------------------- | ----------------------------------------------------------------------- |
//! | `cargo xtask sdk-render [--check]`         | by hand, in CI      | writes the typed API of the `gnoblin` crate ([`sdk_files`]) into `crates/gnoblin/src/generated`, which is committed, or fails when that copy is stale |
//! | `build.rs` of a library or binding crate   | every build         | [`emit_for_build`] writes that crate's targets into `OUT_DIR`             |
//! | `cargo xtask gen-sdks [--out DIR] [--check]` | by hand, in CI    | writes a readable copy (`target/sdk`), or checks the generator's output |
//!
//! The `gnoblin` crate is compiled into every plugin, so its part is rendered once and committed: a plugin's build runs no generator,
//! and the crate has no build dependency on this one, the schema or the types crate. The libraries' static catalogs and the Python
//! and Node classes are rendered by the build that needs them and never committed.
//!
//! The generator reads no clock, no environment variable and no locale, and orders everything by name, so two renders are
//! byte-identical. Every generated file starts with a banner that names the generator, the target and the catalog hash, so a
//! reader who opens one knows not to edit it and where it comes from.
//!
//! Adding a language is one [`Target`] implementation and one line in [`targets`]; `crates/gnoblin-sdkgen/DESIGN.md` is the contract.
//!
//! The descriptions of the classes (the comments above each class, property, method, parameter, signal, signal field, enum and enum value
//! in the schema files) are read once into [`SdkSpec::docs`], and the declaration target (`object-api`) writes them, with the range, unit,
//! default, error codes and example of a member, as `///` doc comments. The `reference` target writes the same facts, and the declarations
//! the Rust target wrote, as one JSON file, which the website's reference is built from.
//!
//! The targets, and the logical paths they write (relative to the output directory):
//!
//! | target       | writes                                                                                        |
//! | ------------ | --------------------------------------------------------------------------------------------- |
//! | `rust`       | `rust-core/generated.rs`: schema names, typed node classes, the error kinds, as one file       |
//! | `object-pyo3` | `rust-pyo3/{model,std,services,module}.rs`: the Python classes over the typed Rust API        |
//! | `object-napi` | `rust-napi/{model,std,services}.rs`: the Node classes over the typed Rust API                 |
//! | `reference`  | `reference/reference.json`: every class, member, enum and callback of the libraries, with its docs |

pub mod abi_c;
#[cfg(test)]
mod augment_tests;
mod coverage;
mod declarations;
mod describe;
mod docs;
mod glue;
mod layout_schema;
mod model;
mod object_api;
mod object_napi;
mod object_pyo3;
mod objects;
mod reference;
mod rust;
mod surface;
mod text;
mod values;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

pub use coverage::{Coverage, KindCoverage, coverage};
pub use docs::{Docs, NamespaceDocs};
pub use model::SdkSpec;
pub use surface::{LockReport, check_surface_lock, render_surface_locks, surface_lines};

/// The command that writes a readable copy of everything, named in every banner and error.
pub const COMMAND: &str = "cargo xtask gen-sdks";

/// The command that writes the committed files of the `gnoblin` crate, named in every banner.
pub const RENDER_COMMAND: &str = "cargo xtask sdk-render";

/// Where the `gnoblin` crate keeps the files [`sdk_files`] renders, relative to the workspace root.
pub const SDK_DIR: &str = "crates/gnoblin/src/generated";

/// The files of the `gnoblin` crate: each rendered logical path and the name the crate includes it by, in `SDK_DIR`.
const SDK_FILES: &[(&str, &str)] = &[
    ("rust-core/generated.rs", "core.rs"),
    ("rust-objects/model_api.rs", "model_api.rs"),
    ("rust-objects/services_api.rs", "services_api.rs"),
    ("rust-objects/std_api.rs", "std_api.rs"),
];

/// The files of the `gnoblin` crate (and of the workspace crate `gnoblin-core`, which includes the core's part): the schema's names,
/// the error kinds and the typed classes of `gnoblin.model`, `gnoblin.std` and `gnoblin.services`, formatted by `rustfmt` with the
/// configuration `config`. Each is `(file name in SDK_DIR, text)`, sorted by name.
///
/// # Errors
///
/// A target cannot render, a file the crate includes is not rendered, or `rustfmt` fails.
pub fn sdk_files(spec: &SdkSpec, config: &Path) -> Result<Vec<(String, String)>, String> {
    let mut rendered = Vec::new();
    for target in ["rust", "object-api"] {
        rendered.extend(render(spec, Some(target))?);
    }
    let files = files_of(&rendered);
    let mut out = Vec::new();
    for (logical, name) in SDK_FILES {
        let (_, text) = files
            .iter()
            .find(|(path, _)| path == logical)
            .ok_or_else(|| format!("the generator renders no {logical}, which the `gnoblin` crate includes as {name}"))?;
        let text = format_rust(text, config).map_err(|error| format!("{logical}: {error}"))?;
        out.push(((*name).to_owned(), text));
    }
    out.sort();
    Ok(out)
}

/// The comment syntax of a generated file's banner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Comment {
    /// `// text`: Rust, C.
    Slashes,
    /// `# text`: TOML, plugin.
    Hash,
}

/// One generated file.
pub struct File {
    /// The logical path, relative to the output directory (`reference/reference.json`).
    pub path: String,
    /// The comment syntax of the banner this file gets; `None` for a file that must not start with one.
    pub comment: Option<Comment>,
    /// The content, without the banner.
    pub text: String,
}

/// A language an SDK is generated for.
pub trait Target {
    /// The name `--target` takes and the banner prints.
    fn name(&self) -> &'static str;

    /// Renders the target's files.
    fn generate(&self, spec: &SdkSpec) -> Result<Vec<File>, String>;
}

/// Every target, in the order they run.
pub fn targets() -> Vec<Box<dyn Target>> {
    vec![
        Box::new(rust::RustTarget),
        Box::new(objects::ObjectsTarget),
        Box::new(object_api::ObjectApiTarget),
        Box::new(object_pyo3::ObjectPyo3Target),
        Box::new(object_napi::ObjectNapiTarget),
        Box::new(reference::ReferenceTarget),
    ]
}

/// The banner of a generated file.
fn banner(spec: &SdkSpec, target: &str, comment: Comment) -> String {
    let lines = [
        format!(
            "GENERATED by gnoblin-sdkgen (target: {target}) from the schema and the ABI crates. Do not edit: change those and render again"
        ),
        format!(
            "(`{RENDER_COMMAND}` for the files of the `gnoblin` crate; a build renders the rest; `{COMMAND} --out DIR` writes a readable copy)."
        ),
        format!(
            "catalog 0x{:016x}, {}",
            spec.catalog_hash,
            spec.libraries
                .iter()
                .map(|library| format!("{}-abi {}.{}", library.name, library.abi.0, library.abi.1))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    ];
    let prefix = match comment {
        Comment::Slashes => "//",
        Comment::Hash => "#",
    };
    let mut text = String::new();
    for line in lines {
        text.push_str(prefix);
        text.push(' ');
        text.push_str(&line);
        text.push('\n');
    }
    text
}

/// Formats Rust source the way `cargo fmt` would, with the toolchain the repository pins and its `rustfmt.toml`, so a readable
/// copy of a generated Rust file looks like source. Builds do not call it: the compiler does not care.
///
/// # Errors
///
/// `rustfmt` is not installed or refused the source.
pub fn format_rust(source: &str, config: &Path) -> Result<String, String> {
    use std::io::Write as _;
    use std::process::{Command, Stdio};
    let mut child = Command::new("rustfmt")
        .args(["--edition", "2024", "--config-path"])
        .arg(config)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("cannot run rustfmt (it is a component of the pinned toolchain): {error}"))?;
    let mut stdin = child.stdin.take().ok_or("rustfmt has no stdin")?;
    let input = source.to_owned();
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let output = child
        .wait_with_output()
        .map_err(|error| format!("rustfmt did not finish: {error}"))?;
    writer
        .join()
        .map_err(|_| "the rustfmt writer panicked".to_owned())?
        .map_err(|error| format!("cannot feed rustfmt: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "rustfmt refused the generated source: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    String::from_utf8(output.stdout).map_err(|error| format!("rustfmt wrote invalid UTF-8: {error}"))
}

/// The files one target rendered: `(path, full text)` pairs, banners included, in path order.
pub struct TargetFiles {
    /// The target's name.
    pub target: &'static str,
    /// The files, sorted by path.
    pub files: Vec<(String, String)>,
}

/// Renders every selected target to `(path, full text)` pairs, banners included. The text is not formatted.
///
/// # Errors
///
/// A target cannot render, renders a path twice, or `only` names no target.
pub fn render(spec: &SdkSpec, only: Option<&str>) -> Result<Vec<TargetFiles>, String> {
    let mut rendered = Vec::new();
    for target in targets() {
        if only.is_some_and(|only| only != target.name()) {
            continue;
        }
        let mut files = Vec::new();
        for file in target.generate(spec)? {
            let text = match file.comment {
                Some(comment) => format!("{}\n{}", banner(spec, target.name(), comment), file.text),
                None => file.text,
            };
            files.push((file.path, text));
        }
        let mut seen = BTreeSet::new();
        for (path, _) in &files {
            if !seen.insert(path.clone()) {
                return Err(format!("target {} generates {path} twice", target.name()));
            }
        }
        files.sort();
        rendered.push(TargetFiles {
            target: target.name(),
            files,
        });
    }
    if rendered.is_empty() {
        return Err(format!("no target named {}", only.unwrap_or("")));
    }
    Ok(rendered)
}

/// Runs `rustfmt` over every Rust file of `rendered`.
///
/// # Errors
///
/// `rustfmt` fails on a file.
pub fn format_all(rendered: &mut [TargetFiles], config: &Path) -> Result<(), String> {
    for target in rendered {
        for (path, text) in &mut target.files {
            if path.ends_with(".rs") {
                *text = format_rust(text, config).map_err(|error| format!("{path}: {error}"))?;
            }
        }
    }
    Ok(())
}

/// Every file of `rendered`, in target order then path order.
pub fn files_of(rendered: &[TargetFiles]) -> Vec<(String, String)> {
    rendered
        .iter()
        .flat_map(|target| target.files.iter().cloned())
        .collect()
}

/// Writes `files` under `dir`, creating directories, and leaves a file whose text is already there alone (so a build does not
/// touch what did not change). Returns the paths written.
///
/// # Errors
///
/// A directory or a file cannot be written.
pub fn write_files(dir: &Path, files: &[(String, String)]) -> Result<Vec<String>, String> {
    let mut written = Vec::new();
    for (path, text) in files {
        let full: PathBuf = dir.join(path);
        if fs::read_to_string(&full).ok().as_deref() == Some(text.as_str()) {
            continue;
        }
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        }
        fs::write(&full, text).map_err(|error| format!("cannot write {}: {error}", full.display()))?;
        written.push(path.clone());
    }
    Ok(written)
}

/// What a `build.rs` calls: renders the targets named in `wanted` (names of [`targets`]) from the schema files of the crates this
/// generator was compiled with ([`SdkSpec::load_packaged`]) and writes them under `OUT_DIR`, then tells cargo to rerun when those
/// files change. It works the same in the workspace and in a crate from crates.io. Returns the logical path of every file the targets
/// render, sorted, so a script that embeds them lists exactly these and not what an earlier build left in `OUT_DIR`.
///
/// The files keep their logical paths, so a build script that embeds one reads `OUT_DIR/js/gnoblin-core/generated/abi.ts`. A
/// failure ends the script with a message, which is what a build script's failure looks like.
pub fn emit_for_build(wanted: &[&str]) -> Vec<String> {
    match emit(wanted) {
        Ok(paths) => paths,
        Err(error) => {
            eprintln!("[sdkgen] {error}");
            std::process::exit(1);
        }
    }
}

/// What the `build.rs` of a crate that serves a catalog of its own calls (a test fixture, not a library of the desktop): renders the
/// static catalog (`rust-objects/<stem>_catalog.rs`) and the typed API (`rust-objects/<stem>_api.rs`) of the namespace in the schema
/// files under `dirs`, relative to the crate, into `OUT_DIR`. The namespace is the one `dirs` declare.
pub fn emit_catalog_for_build(dirs: &[&str], stem: &str) {
    if let Err(error) = emit_catalog(dirs, stem) {
        eprintln!("[sdkgen] {error}");
        std::process::exit(1);
    }
}

fn emit_catalog(dirs: &[&str], stem: &str) -> Result<(), String> {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").map_err(|_| "CARGO_MANIFEST_DIR is not set".to_owned())?;
    let out = std::env::var("OUT_DIR").map_err(|_| "OUT_DIR is not set".to_owned())?;
    let paths: Vec<PathBuf> = dirs.iter().map(|dir| Path::new(&manifest).join(dir)).collect();
    for path in &paths {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    let refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    let catalog = gnoblin_schema::Catalog::load_dirs(&refs, &[])
        .map_err(|error| format!("the catalog does not load: {error}"))?;
    let namespaces = catalog.namespaces();
    let [namespace] = namespaces.as_slice() else {
        return Err(format!(
            "expected one namespace under {dirs:?}, found {}",
            namespaces.len()
        ));
    };
    let files = vec![
        (
            format!("rust-objects/{stem}_catalog.rs"),
            objects::render(&catalog, namespace)?,
        ),
        (
            format!("rust-objects/{stem}_api.rs"),
            object_api::render(&catalog, namespace)?,
        ),
    ];
    write_files(Path::new(&out), &files)?;
    Ok(())
}

fn emit(wanted: &[&str]) -> Result<Vec<String>, String> {
    let out = std::env::var("OUT_DIR").map_err(|_| "OUT_DIR is not set".to_owned())?;
    // The schema files of the crates this generator was compiled with: the workspace's in the workspace, the packaged ones in a
    // crate from crates.io. Never a path relative to the crate being built, which a packaged crate does not have.
    for dir in SdkSpec::packaged_dirs() {
        println!("cargo:rerun-if-changed={dir}");
    }
    let spec = SdkSpec::load_packaged()?;
    let mut paths = Vec::new();
    for name in wanted {
        let files = files_of(&render(&spec, Some(name))?);
        write_files(Path::new(&out), &files)?;
        paths.extend(files.into_iter().map(|(path, _)| path));
    }
    paths.sort();
    Ok(paths)
}

/// The workspace root, for the tests of every module.
#[cfg(test)]
pub(crate) fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        workspace_root()
    }

    /// Two renders are the same bytes: nothing the generator reads changes between calls.
    #[test]
    fn two_renders_are_byte_identical() {
        let spec = SdkSpec::load(&root()).expect("the specification loads");
        let first = files_of(&render(&spec, None).expect("every target renders"));
        let second = files_of(&render(&spec, None).expect("every target renders again"));
        assert_eq!(first, second);
    }

    #[test]
    fn every_generated_file_carries_the_banner_and_the_catalog_hash() {
        let spec = SdkSpec::load(&root()).expect("the specification loads");
        let hash = format!("0x{:016x}", spec.catalog_hash);
        for target in render(&spec, None).expect("every target renders") {
            assert!(!target.files.is_empty(), "{} renders nothing", target.target);
            for (path, text) in target.files {
                let head: String = text.lines().take(6).collect::<Vec<_>>().join("\n");
                assert!(head.contains("GENERATED by gnoblin-sdkgen"), "{path} has no banner");
                assert!(head.contains(&hash), "{path} does not name the catalog hash");
            }
        }
    }

    #[test]
    fn targets_have_distinct_names_and_no_two_write_one_path() {
        let all = targets();
        let mut names = BTreeSet::new();
        for target in &all {
            assert!(names.insert(target.name()), "{} twice", target.name());
        }
        let spec = SdkSpec::load(&root()).expect("the specification loads");
        let mut paths = BTreeSet::new();
        for (path, _) in files_of(&render(&spec, None).expect("every target renders")) {
            assert!(paths.insert(path.clone()), "{path} is written by two targets");
        }
    }

    /// Nothing the generator writes starts in a directory a person edits: every logical path begins with one of the output roots.
    #[test]
    fn paths_are_logical_not_repository_paths() {
        let spec = SdkSpec::load(&root()).expect("the specification loads");
        for (path, _) in files_of(&render(&spec, None).expect("every target renders")) {
            assert!(
                ["rust-core/", "rust-objects/", "rust-pyo3/", "rust-napi/", "reference/"]
                    .iter()
                    .any(|prefix| path.starts_with(prefix)),
                "{path}"
            );
        }
    }

    #[test]
    fn write_files_touches_only_what_changed() {
        let scratch = tempfile::tempdir().expect("a directory");
        let files = vec![("a/b.txt".to_owned(), "one\n".to_owned())];
        assert_eq!(write_files(scratch.path(), &files).expect("written"), ["a/b.txt"]);
        assert!(write_files(scratch.path(), &files).expect("rewritten").is_empty());
        let changed = vec![("a/b.txt".to_owned(), "two\n".to_owned())];
        assert_eq!(write_files(scratch.path(), &changed).expect("changed"), ["a/b.txt"]);
    }
    /// The text of one generated file.
    fn generated(target: &str, path: &str) -> String {
        let spec = SdkSpec::load(&root()).expect("the specification loads");
        let rendered = render(&spec, Some(target)).expect("the target renders");
        files_of(&rendered)
            .into_iter()
            .find(|(file, _)| file == path)
            .unwrap_or_else(|| panic!("{path} is not rendered"))
            .1
    }

    /// The lines of `text` that declare `member` (a getter, a property or an event), each of which a test then reads.
    fn declaring<'a>(text: &'a str, member: &str) -> Vec<&'a str> {
        let lines: Vec<&str> = text.lines().filter(|line| line.contains(member)).collect();
        assert!(!lines.is_empty(), "{member} is declared");
        lines
    }

    #[test]
    fn rust_reads_an_optional_scalar_property_as_an_option_and_its_change_event_with_it() {
        // `Process.exit_code` is absent while the process runs, and `Keyboard.repeat_rate` is none for the system's: a getter typed
        // `i64` or `f64` could only fail on them.
        let rust = generated("object-api", "rust-objects/model_api.rs");
        for line in declaring(&rust, "pub fn exit_code(&self)") {
            assert!(line.contains("Result<Option<i64>>"), "{line}");
        }
        for line in declaring(&rust, "pub fn repeat_rate(&self)") {
            assert!(line.contains("Result<Option<f64>>"), "{line}");
        }
        for line in declaring(&rust, "pub fn on_exit_code_changed(") {
            assert!(line.contains(", Option<i64>)"), "{line}");
        }
    }

    #[test]
    fn a_rust_change_event_of_an_optional_property_hands_the_closure_an_option() {
        // `Audio.default_output` is an optional object: a reader of the property gets an `Option`, and the closure of its change event
        // is told `None` when the default goes, so it takes an `Option` as well (a closure typed with the object failed with "expected
        // an object, got none" the moment the property became absent). A property that is not optional hands the value itself.
        let services = generated("object-api", "rust-objects/services_api.rs");
        let signature = |name: &str| {
            services
                .lines()
                .find(|line| line.contains(&format!("pub fn {name}(&self, mut run")))
                .unwrap_or_else(|| panic!("{name} is declared"))
                .to_owned()
        };
        let optional = signature("on_default_output_changed");
        assert!(optional.contains(", Option<AudioDevice>)"), "{optional}");
        let required = signature("on_volume_changed");
        assert!(required.contains(", f64)"), "{required}");
    }

    #[test]
    fn a_schema_description_is_the_doc_comment_of_its_member() {
        let sentence = "True while the session has been idle for `ms` with no inhibitor.";
        let rust = generated("object-api", "rust-objects/model_api.rs");
        assert!(rust.contains(&format!("/// {sentence}")), "a doc comment");
        // A member an augment adds to a core class has the augment's description.
        let moved = "Starts moving the window with the arrow keys.";
        let rust_std = generated("object-api", "rust-objects/std_api.rs");
        assert!(
            rust_std.contains(&format!("/// {moved}")),
            "the augment's member in a doc comment"
        );
    }

    #[test]
    fn a_string_list_is_any_iterable_and_trailing_optionals_make_a_second_method() {
        let rust = generated("object-api", "rust-objects/model_api.rs");
        // `spawn(argv: list<string>, options?)`: the short form leaves `options` out, and `spawn_with` takes it.
        assert!(
            rust.contains(
                "pub fn spawn(&self, argv: impl IntoIterator<Item = impl AsRef<str>>) -> crate::Result<Process>"
            ),
            "spawn takes any iterable of strings"
        );
        assert!(
            rust.contains(
                "pub fn spawn_with<'o>(&self, argv: impl IntoIterator<Item = impl AsRef<str>>, options: impl Into<Option<&'o SpawnOptions>>) -> crate::Result<Process>"
            ),
            "spawn_with takes the optional options"
        );
        // A trailing optional callback is an `Option` of the closure in the `_with` form.
        assert!(
            rust.contains("pub fn bind(&self, trigger: &str) -> crate::Result<Binding>"),
            "bind leaves its optional action and options out"
        );
        assert!(
            rust.contains(
                "pub fn bind_with<'o>(&self, trigger: &str, action: Option<impl FnMut(&Gnoblin, BindingEvent) -> crate::Result<bool> + 'static>, options: impl Into<Option<&'o BindingOptions>>) -> crate::Result<Binding>"
            ),
            "bind_with takes both"
        );
    }

    /// A service is reached with `get`, so a failure to reach it names `Class.get`.
    #[test]
    fn a_rust_service_names_get_as_the_target_of_a_failed_get() {
        let model = generated("object-api", "rust-objects/model_api.rs");
        let mut services = 0;
        for (start, _) in model.match_indices("    pub fn get(objects: &Objects") {
            let body = &model[start..];
            let body = &body[..body.find("\n    }\n").expect("the function ends")];
            assert!(body.contains("\"get\")"), "{body}");
            assert!(!body.contains("\"new\")"), "{body}");
            services += 1;
        }
        assert!(services > 0, "the core catalog has a service");
    }
}
