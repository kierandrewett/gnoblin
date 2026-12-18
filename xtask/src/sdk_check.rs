//! `cargo xtask sdk-check`: the Rust plugin SDK is one set of crates that crates.io takes as it is.
//!
//! Two crates are published, in the order of [`PUBLISHED`]: `gnoblin-macros` (the attribute macros: a proc-macro must be a crate of
//! its own) and `gnoblin`, the crate a plugin names, which holds everything else a plugin compiles. The rest of the SDK's code
//! is files of `gnoblin` that workspace crates (`gnoblin-core`, the ABI crates, `gnoblin-object`, `gnoblin-bridge-client`) compile
//! for the libraries and tools; they are `publish = false` and never in a plugin's dependency graph. `gnoblin` pins the macros
//! exactly (`=`), or Cargo could pair it with the macros of another release. The check reads `cargo metadata` and the root manifest,
//! and fails on:
//!
//! - a crate that sets `publish = true` and is not in [`PUBLISHED`], or one in it that does not;
//! - a version other than the workspace version, or an entry of `[workspace.dependencies]` that does not pin it exactly;
//! - a normal or build dependency on another SDK crate that is not `=<version>`, or that comes later in the release order;
//! - any other normal or build dependency that is not a crates.io release: a path-only or git dependency (an unpublished workspace
//!   crate), or `*`. Dev-dependencies do not count, because Cargo leaves them out of the package;
//! - missing crates.io metadata (description, repository, homepage, documentation, README, keywords, categories), a licence
//!   other than [`LICENSE`], or a licence text that is missing or differs from the other crates';
//! - a docs.rs feature list that is not every feature except the test-only ones;
//! - an `ABI_MAJOR` of the core, std or services ABI that the breaking line of the version is not built for
//!   ([`ABI_MAJORS`]);
//! - generated files of `gnoblin` (`crates/gnoblin/src/generated`) that differ from what the generator renders now
//!   (`cargo xtask sdk-render`).
//!
//! With `--crates DIR` it also checks the packages that `cargo publish --dry-run` wrote to DIR: one `.crate` per SDK crate at
//! the workspace version, each within the crates.io upload limit. `--list` prints the crates in release order, one per line,
//! for the `-p` arguments of `cargo publish`.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use serde_json::Value;

use crate::metadata;

/// The published SDK crates, in release order: each depends only on crates above it.
pub const PUBLISHED: &[&str] = &["gnoblin-macros", "gnoblin"];

/// The licence of every SDK crate. The rest of the workspace is GPL-2.0-or-later.
pub const LICENSE: &str = "MIT OR Apache-2.0";

/// The licence texts each SDK crate ships, identical in all of them.
const LICENSE_FILES: &[&str] = &["LICENSE-MIT", "LICENSE-APACHE"];

/// Features that exist for the ABI upgrade tests only. docs.rs leaves them out.
const TEST_ONLY_FEATURES: &[&str] = &["next-minor", "next-major"];

/// Where `cargo metadata` says a crates.io dependency comes from.
const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

/// The largest `.crate` crates.io accepts.
const MAX_CRATE_BYTES: u64 = 10 * 1024 * 1024;

/// The ABI major each breaking line of the SDK crates is built for, the same for the core, std and services libraries. A
/// change of `ABI_MAJOR` comes with a breaking version of the crates (the minor while Gnoblin is 0.x, the major from 1.0):
/// add the new line with its major. Never change a line that has been released.
const ABI_MAJORS: &[(&str, u32)] = &[("0.2", 1)];

pub fn run(args: &[String]) -> ExitCode {
    match args {
        [] => report(None),
        [flag, dir] if flag == "--crates" => report(Some(Path::new(dir))),
        [flag] if flag == "--list" => {
            for name in PUBLISHED {
                println!("{name}");
            }
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("usage: cargo xtask sdk-check [--crates DIR | --list]");
            ExitCode::from(2)
        }
    }
}

fn report(crates: Option<&Path>) -> ExitCode {
    let loaded = load(Path::new("."));
    let (packages, manifest) = match loaded {
        Ok(loaded) => loaded,
        Err(error) => {
            eprintln!("[sdk-check] {error}");
            return ExitCode::from(2);
        }
    };
    let abi = [
        ("gnoblin-core-abi", gnoblin_core_abi::ABI_MAJOR),
        ("gnoblin-std-abi", gnoblin_std_abi::ABI_MAJOR),
        ("gnoblin-services-abi", gnoblin_services_abi::ABI_MAJOR),
    ];
    let mut problems = check(&packages, &manifest, &abi);
    if let (Some(dir), Some(version)) = (crates, workspace_version(&manifest)) {
        problems.extend(check_crate_files(dir, version));
    }
    // The generated files `gnoblin` ships are committed, so a package built from stale ones would describe another catalog.
    match crate::sdk_render::check(Path::new(".")) {
        Ok(stale) => problems.extend(
            stale
                .into_iter()
                .map(|line| format!("{line}; run `cargo xtask sdk-render` and commit")),
        ),
        Err(error) => problems.push(format!("the generator does not render: {error}")),
    }
    if problems.is_empty() {
        let version = workspace_version(&manifest).unwrap_or_default();
        let packaged = if crates.is_some() {
            ", packages present and within the upload limit"
        } else {
            ""
        };
        println!(
            "[sdk-check] {} SDK crates at {version}: pins exact, metadata and licences complete, release order holds{packaged}",
            PUBLISHED.len()
        );
        return ExitCode::SUCCESS;
    }
    for problem in &problems {
        println!("[sdk-check] {problem}");
    }
    eprintln!("[sdk-check] {} problem(s) in the published SDK", problems.len());
    ExitCode::FAILURE
}

/// The workspace's packages, as `cargo metadata` reports them, and its root manifest.
fn load(directory: &Path) -> Result<(Vec<Value>, toml::Table), String> {
    let document: Value =
        serde_json::from_str(&metadata::json(directory)?).map_err(|error| format!("invalid metadata JSON: {error}"))?;
    let root = document
        .get("workspace_root")
        .and_then(Value::as_str)
        .ok_or("the metadata names no workspace root")?;
    let path = Path::new(root).join("Cargo.toml");
    let text = fs::read_to_string(&path).map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let manifest = toml::from_str(&text).map_err(|error| format!("invalid TOML in {}: {error}", path.display()))?;
    let packages = document
        .get("packages")
        .and_then(Value::as_array)
        .ok_or("the metadata has no `packages` array")?
        .clone();
    Ok((packages, manifest))
}

/// `[workspace.package] version` of the root manifest.
fn workspace_version(manifest: &toml::Table) -> Option<&str> {
    manifest.get("workspace")?.get("package")?.get("version")?.as_str()
}

/// Every problem with the published set, one line each. `abi` is each ABI crate with its `ABI_MAJOR`.
fn check(packages: &[Value], manifest: &toml::Table, abi: &[(&str, u32)]) -> Vec<String> {
    let mut problems = Vec::new();
    let Some(version) = workspace_version(manifest) else {
        return vec!["the root Cargo.toml has no `[workspace.package] version`".to_owned()];
    };
    let pin = format!("={version}");

    for package in packages {
        let name = text(package, "name");
        if publishable(package) && !PUBLISHED.contains(&name) {
            problems.push(format!(
                "`{name}` can be published, but it is not an SDK crate (xtask/src/sdk_check.rs); set `publish = false` or \
                 add it to the list"
            ));
        }
    }

    let dependencies = manifest
        .get("workspace")
        .and_then(|workspace| workspace.get("dependencies"))
        .and_then(toml::Value::as_table);
    // The first crate's text of each licence file, which every other crate's must equal.
    let mut first_texts: Vec<Option<(&str, Vec<u8>)>> = vec![None; LICENSE_FILES.len()];
    for (position, name) in PUBLISHED.iter().enumerate() {
        let entry = dependencies.and_then(|dependencies| dependencies.get(*name));
        let entry_version = entry
            .and_then(|entry| entry.get("version"))
            .and_then(toml::Value::as_str);
        let entry_path = entry.and_then(|entry| entry.get("path"));
        if entry_version != Some(pin.as_str()) || entry_path.is_none() {
            problems.push(format!(
                "`[workspace.dependencies]` must name `{name}` with its path and `version = \"{pin}\"` (it has {})",
                entry_version.map_or_else(|| "no version".to_owned(), |found| format!("`{found}`"))
            ));
        }

        let Some(package) = packages.iter().find(|package| text(package, "name") == *name) else {
            problems.push(format!("SDK crate `{name}` is not a member of the workspace"));
            continue;
        };
        if !publishable(package) {
            problems.push(format!("SDK crate `{name}` does not set `publish = true`"));
        }
        if text(package, "version") != version {
            problems.push(format!(
                "`{name}` is at {}, not the workspace version {version}",
                text(package, "version")
            ));
        }
        problems.extend(package_metadata(package, name));
        problems.extend(docs_rs_features(package, name));
        problems.extend(dependency_problems(package, name, position, &pin));

        let directory = package_directory(package);
        for (file, reference) in LICENSE_FILES.iter().zip(&mut first_texts) {
            let path = directory.join(file);
            let Ok(bytes) = fs::read(&path) else {
                problems.push(format!("`{name}` has no {file} (crates/gnoblin has the text)"));
                continue;
            };
            match reference {
                None => *reference = Some((*name, bytes)),
                Some((first, first_bytes)) if *first_bytes != bytes => {
                    problems.push(format!("{file} of `{name}` differs from the one of `{first}`"));
                }
                Some(_) => {}
            }
        }
    }

    problems.extend(abi_problems(version, abi));
    problems
}

/// A required metadata field that is missing or wrong.
fn package_metadata(package: &Value, name: &str) -> Vec<String> {
    let mut problems = Vec::new();
    for field in ["description", "repository", "homepage"] {
        if text(package, field).is_empty() {
            problems.push(format!("`{name}` has no `{field}`"));
        }
    }
    if text(package, "license") != LICENSE {
        problems.push(format!(
            "`{name}` is licensed `{}`; the SDK crates are `{LICENSE}`",
            text(package, "license")
        ));
    }
    let documentation = format!("https://docs.rs/{name}");
    if text(package, "documentation") != documentation {
        problems.push(format!("`{name}` must set `documentation = \"{documentation}\"`"));
    }
    match package.get("readme").and_then(Value::as_str) {
        None => problems.push(format!("`{name}` has no `readme`")),
        Some(readme) if !package_directory(package).join(readme).is_file() => {
            problems.push(format!("the readme of `{name}`, {readme}, does not exist"));
        }
        Some(_) => {}
    }
    for field in ["keywords", "categories"] {
        if package.get(field).and_then(Value::as_array).is_none_or(Vec::is_empty) {
            problems.push(format!("`{name}` has no `{field}`"));
        }
    }
    problems
}

/// docs.rs must build every feature except the test-only ones, and never `all-features`.
fn docs_rs_features(package: &Value, name: &str) -> Vec<String> {
    let docs_rs = package
        .get("metadata")
        .and_then(|metadata| metadata.get("docs"))
        .and_then(|docs| docs.get("rs"));
    if docs_rs
        .and_then(|table| table.get("all-features"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        return vec![format!(
            "`{name}` sets docs.rs `all-features`, which turns on the test-only features; list the features instead"
        )];
    }
    let listed: BTreeSet<&str> = docs_rs
        .and_then(|table| table.get("features"))
        .and_then(Value::as_array)
        .map(|features| features.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let expected: BTreeSet<&str> = package
        .get("features")
        .and_then(Value::as_object)
        .map(|features| {
            features
                .keys()
                .map(String::as_str)
                .filter(|feature| *feature != "default" && !TEST_ONLY_FEATURES.contains(feature))
                .collect()
        })
        .unwrap_or_default();
    if listed == expected {
        return Vec::new();
    }
    vec![format!(
        "`{name}` lists docs.rs features {listed:?}; it must list every feature except the test-only ones: {expected:?}"
    )]
}

/// The normal and build dependencies of the SDK crate at `position` in [`PUBLISHED`] that crates.io would not take or that
/// break the set.
fn dependency_problems(package: &Value, name: &str, position: usize, pin: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let dependencies = package
        .get("dependencies")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    for dependency in dependencies {
        let kind = dependency.get("kind").and_then(Value::as_str);
        if kind == Some("dev") {
            continue;
        }
        let kind = kind.unwrap_or("normal");
        let dep = text(dependency, "name");
        let requirement = text(dependency, "req");
        if let Some(dep_position) = PUBLISHED.iter().position(|published| *published == dep) {
            if requirement != pin {
                problems.push(format!(
                    "`{name}` has a {kind} dependency on `{dep}` at `{requirement}`; the SDK crates pin each other exactly \
                     (`{pin}`)"
                ));
            }
            if dep_position >= position {
                problems.push(format!(
                    "`{name}` depends on `{dep}`, which comes after it in the release order (xtask/src/sdk_check.rs)"
                ));
            }
        } else if dependency.get("path").and_then(Value::as_str).is_some() {
            problems.push(format!(
                "`{name}` has a path-only {kind} dependency on `{dep}`, which is not an SDK crate: crates.io cannot \
                 resolve it"
            ));
        } else if dependency.get("source").and_then(Value::as_str) != Some(CRATES_IO) {
            problems.push(format!(
                "`{name}` has a {kind} dependency on `{dep}` from {}, not from crates.io",
                dependency.get("source").and_then(Value::as_str).unwrap_or("nowhere")
            ));
        } else if requirement == "*" {
            problems.push(format!(
                "`{name}` has a {kind} dependency on `{dep}` at `*`, which crates.io refuses"
            ));
        }
    }
    problems
}

/// Whether each ABI crate's `ABI_MAJOR` is the one [`ABI_MAJORS`] names for the breaking line of `version`.
fn abi_problems(version: &str, abi: &[(&str, u32)]) -> Vec<String> {
    let line = breaking_line(version);
    let Some(&(_, expected)) = ABI_MAJORS.iter().find(|(known, _)| *known == line) else {
        return vec![format!(
            "the SDK line {line} (version {version}) has no ABI major in `ABI_MAJORS` (xtask/src/sdk_check.rs); add it"
        )];
    };
    abi.iter()
        .filter(|(_, major)| *major != expected)
        .map(|(crate_name, major)| {
            format!(
                "`{crate_name}` has ABI_MAJOR {major}, but the SDK line {line} is built for ABI {expected}: a change of ABI \
                 major needs a breaking crate version, and a new line in `ABI_MAJORS`"
            )
        })
        .collect()
}

/// The part of a version that a breaking change moves: `0.<minor>` before 1.0, `<major>` after it.
fn breaking_line(version: &str) -> String {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let mut parts = core.split('.');
    let major = parts.next().unwrap_or_default();
    match (major, parts.next()) {
        ("0", Some(minor)) => format!("0.{minor}"),
        _ => major.to_owned(),
    }
}

/// The packages in `dir`: one `<name>-<version>.crate` per SDK crate, each within the upload limit.
fn check_crate_files(dir: &Path, version: &str) -> Vec<String> {
    let mut problems = Vec::new();
    for name in PUBLISHED {
        let path = dir.join(format!("{name}-{version}.crate"));
        match fs::metadata(&path) {
            Err(error) => problems.push(format!("no package {}: {error}", path.display())),
            Ok(file) if file.len() > MAX_CRATE_BYTES => problems.push(format!(
                "{} is {} bytes, over the crates.io limit of {MAX_CRATE_BYTES}",
                path.display(),
                file.len()
            )),
            Ok(_) => {}
        }
    }
    problems
}

/// Whether crates.io is among the registries a package may be published to: `publish` is null for any registry and a list
/// of registries otherwise (empty for `publish = false`).
fn publishable(package: &Value) -> bool {
    match package.get("publish") {
        None | Some(Value::Null) => true,
        Some(Value::Array(registries)) => registries.iter().any(|registry| registry.as_str() == Some("crates-io")),
        Some(_) => false,
    }
}

/// The folder of a package's manifest.
fn package_directory(package: &Value) -> &Path {
    Path::new(text(package, "manifest_path"))
        .parent()
        .unwrap_or(Path::new("."))
}

/// A string field of a metadata object, or `""`.
fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value.get(field).and_then(Value::as_str).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const VERSION: &str = "0.2.0-alpha.3";

    /// The SDK crates as `cargo metadata` reports them, each a chain on the one before it, with their files in `root`.
    fn workspace(root: &Path) -> Vec<Value> {
        PUBLISHED
            .iter()
            .enumerate()
            .map(|(position, name)| {
                let directory = root.join(name);
                fs::create_dir_all(&directory).unwrap();
                fs::write(directory.join("README.md"), "# readme\n").unwrap();
                fs::write(directory.join("LICENSE-MIT"), "mit\n").unwrap();
                fs::write(directory.join("LICENSE-APACHE"), "apache\n").unwrap();
                let dependencies: Vec<Value> = match position {
                    0 => vec![json!({"name": "serde", "req": "^1.0.230", "kind": null, "source": CRATES_IO})],
                    _ => vec![json!({
                        "name": PUBLISHED[position - 1],
                        "req": format!("={VERSION}"),
                        "kind": null,
                        "source": null,
                        "path": root.join(PUBLISHED[position - 1]).display().to_string(),
                    })],
                };
                json!({
                    "name": name,
                    "version": VERSION,
                    "publish": null,
                    "description": "a part of the SDK",
                    "license": LICENSE,
                    "repository": "https://example.com/gnoblin",
                    "homepage": "https://example.com",
                    "documentation": format!("https://docs.rs/{name}"),
                    "readme": "README.md",
                    "keywords": ["gnoblin"],
                    "categories": ["api-bindings"],
                    "features": {"program": [], "next-minor": []},
                    "metadata": {"docs": {"rs": {"features": ["program"]}}},
                    "manifest_path": directory.join("Cargo.toml").display().to_string(),
                    "dependencies": dependencies,
                })
            })
            .collect()
    }

    fn manifest() -> toml::Table {
        let mut text = format!("[workspace.package]\nversion = \"{VERSION}\"\n\n[workspace.dependencies]\n");
        for name in PUBLISHED {
            text.push_str(&format!(
                "{name} = {{ path = \"crates/{name}\", version = \"={VERSION}\" }}\n"
            ));
        }
        toml::from_str(&text).unwrap()
    }

    const ABI_ONE: &[(&str, u32)] = &[("gnoblin-core-abi", 1), ("gnoblin-std-abi", 1)];

    fn problems_with(change: impl FnOnce(&mut Vec<Value>)) -> Vec<String> {
        let root = tempfile::tempdir().unwrap();
        let mut packages = workspace(root.path());
        change(&mut packages);
        check(&packages, &manifest(), ABI_ONE)
    }

    fn package<'a>(packages: &'a mut [Value], name: &str) -> &'a mut Value {
        packages.iter_mut().find(|package| package["name"] == name).unwrap()
    }

    #[test]
    fn a_complete_set_passes() {
        assert_eq!(problems_with(|_| {}), Vec::<String>::new());
    }

    #[test]
    fn a_loose_pin_between_sdk_crates_is_reported() {
        let problems = problems_with(|packages| {
            package(packages, "gnoblin")["dependencies"][0]["req"] = json!(format!("^{VERSION}"));
        });
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("pin each other exactly"), "{problems:?}");
    }

    #[test]
    fn a_loose_workspace_entry_is_reported() {
        let root = tempfile::tempdir().unwrap();
        let mut manifest = manifest();
        manifest["workspace"]["dependencies"]["gnoblin-macros"]["version"] = toml::Value::from(VERSION);
        let problems = check(&workspace(root.path()), &manifest, ABI_ONE);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("`gnoblin-macros`"), "{problems:?}");
    }

    #[test]
    fn a_path_only_or_git_dependency_is_reported() {
        let problems = problems_with(|packages| {
            let dependencies = package(packages, "gnoblin")["dependencies"].as_array_mut().unwrap();
            dependencies
                .push(json!({"name": "gnoblin-secret", "req": "*", "kind": null, "source": null, "path": "/x"}));
            dependencies
                .push(json!({"name": "smithay", "req": "*", "kind": "build", "source": "git+https://example.com/s"}));
            dependencies.push(json!({"name": "tempfile", "req": "*", "kind": "dev", "source": null, "path": "/y"}));
        });
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(
            problems[0].contains("path-only normal dependency on `gnoblin-secret`"),
            "{problems:?}"
        );
        assert!(
            problems[1].contains("build dependency on `smithay` from git+"),
            "{problems:?}"
        );
    }

    #[test]
    fn a_dependency_later_in_the_release_order_is_reported() {
        let problems = problems_with(|packages| {
            package(packages, "gnoblin-macros")["dependencies"] =
                json!([{"name": "gnoblin", "req": format!("={VERSION}"), "kind": null, "source": null, "path": "/g"}]);
        });
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("comes after it in the release order"),
            "{problems:?}"
        );
    }

    #[test]
    fn a_crate_outside_the_list_that_can_be_published_is_reported() {
        let problems = problems_with(|packages| {
            packages.push(json!({"name": "gnoblin-compositor", "publish": null, "dependencies": []}));
            packages.push(json!({"name": "gnoblin-bin", "publish": [], "dependencies": []}));
        });
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("`gnoblin-compositor` can be published"),
            "{problems:?}"
        );
    }

    #[test]
    fn a_version_licence_or_metadata_gap_is_reported() {
        let problems = problems_with(|packages| {
            let core = package(packages, "gnoblin-macros");
            core["version"] = json!("0.2.0-alpha.2");
            core["license"] = json!("GPL-2.0-or-later");
            core["homepage"] = Value::Null;
            core["keywords"] = json!([]);
        });
        assert_eq!(problems.len(), 4, "{problems:?}");
    }

    #[test]
    fn a_licence_text_that_differs_is_reported() {
        let root = tempfile::tempdir().unwrap();
        let packages = workspace(root.path());
        fs::write(root.path().join("gnoblin/LICENSE-MIT"), "other\n").unwrap();
        fs::remove_file(root.path().join("gnoblin-macros/LICENSE-APACHE")).unwrap();
        let problems = check(&packages, &manifest(), ABI_ONE);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(
            problems[0].contains("`gnoblin-macros` has no LICENSE-APACHE"),
            "{problems:?}"
        );
        assert!(problems[1].contains("LICENSE-MIT of `gnoblin` differs"), "{problems:?}");
    }

    #[test]
    fn docs_rs_features_must_be_every_feature_but_the_test_only_ones() {
        let problems = problems_with(|packages| {
            package(packages, "gnoblin")["metadata"]["docs"]["rs"]["features"] = json!(["program", "next-minor"]);
            package(packages, "gnoblin-macros")["metadata"]["docs"]["rs"]["all-features"] = json!(true);
        });
        assert_eq!(problems.len(), 2, "{problems:?}");
    }

    #[test]
    fn an_abi_major_the_line_is_not_built_for_is_reported() {
        let root = tempfile::tempdir().unwrap();
        let packages = workspace(root.path());
        let problems = check(
            &packages,
            &manifest(),
            &[("gnoblin-core-abi", 2), ("gnoblin-std-abi", 1)],
        );
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("`gnoblin-core-abi` has ABI_MAJOR 2"),
            "{problems:?}"
        );
    }

    #[test]
    fn the_breaking_line_is_the_minor_before_one_and_the_major_after() {
        assert_eq!(breaking_line("0.2.0-alpha.3"), "0.2");
        assert_eq!(breaking_line("0.2.7"), "0.2");
        assert_eq!(breaking_line("1.4.0"), "1");
        assert_eq!(breaking_line("2.0.0-rc.1+build"), "2");
    }

    #[test]
    fn packages_must_be_present_and_within_the_upload_limit() {
        let dir = tempfile::tempdir().unwrap();
        for name in PUBLISHED {
            fs::write(dir.path().join(format!("{name}-{VERSION}.crate")), b"crate").unwrap();
        }
        assert_eq!(check_crate_files(dir.path(), VERSION), Vec::<String>::new());
        fs::remove_file(dir.path().join(format!("gnoblin-{VERSION}.crate"))).unwrap();
        let big = fs::File::create(dir.path().join(format!("gnoblin-macros-{VERSION}.crate"))).unwrap();
        big.set_len(MAX_CRATE_BYTES + 1).unwrap();
        assert_eq!(check_crate_files(dir.path(), VERSION).len(), 2);
    }

    #[test]
    fn the_real_workspace_passes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let (packages, manifest) = load(&root).expect("cargo metadata of the workspace");
        let abi = [
            ("gnoblin-core-abi", gnoblin_core_abi::ABI_MAJOR),
            ("gnoblin-std-abi", gnoblin_std_abi::ABI_MAJOR),
            ("gnoblin-services-abi", gnoblin_services_abi::ABI_MAJOR),
        ];
        assert_eq!(check(&packages, &manifest, &abi), Vec::<String>::new());
    }
}
