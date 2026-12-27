//! `cargo xtask set-version VERSION`: set the Gnoblin version, which the published SDK crates carry.
//!
//! A release changes the version in every place that writes it, together:
//!
//! - `[workspace.package] version` of the root manifest, which every member inherits;
//! - the exact pin (`version = "=VERSION"`) of each SDK crate in `[workspace.dependencies]` ([`PUBLISHED`]), which
//!   `cargo xtask sdk-check` requires to equal the workspace version;
//! - `[package] version` of the workspaces of their own that copy the root's package fields
//!   ([`SEPARATE_WORKSPACES`]), and the version of the Node package ([`NODE_PACKAGE`]).
//!
//! Each site must hold the current workspace version, or the command changes nothing and names the site. After
//! writing, it runs `cargo update --workspace` in the root and in each separate workspace, so their lockfiles record the
//! new versions and `--locked` builds keep working; no registry dependency changes.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use serde_json::Value;

use crate::metadata;
use crate::sdk_check::PUBLISHED;

/// The manifests of the workspaces of their own (each with its own `Cargo.lock`) whose `[package] version` is the
/// Gnoblin version, relative to the repository root.
const SEPARATE_WORKSPACES: &[&str] = &[
    "crates/gnoblin-devkit/Cargo.toml",
    "crates/gnoblin-node/Cargo.toml",
    "crates/gnoblin-python/Cargo.toml",
    "crates/gnoblin-bin/tests/program-fixture/Cargo.toml",
    "examples/49-program-rust/Cargo.toml",
];

/// The Node SDK's `package.json`, whose `version` is the Gnoblin version.
const NODE_PACKAGE: &str = "crates/gnoblin-node/package.json";

pub fn run(args: &[String]) -> ExitCode {
    let [version] = args else {
        eprintln!("usage: cargo xtask set-version VERSION");
        return ExitCode::from(2);
    };
    match set(version) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("[set-version] {error}");
            ExitCode::FAILURE
        }
    }
}

fn set(version: &str) -> Result<(), String> {
    if !valid(version) {
        return Err(format!(
            "`{version}` is not a version crates.io takes: MAJOR.MINOR.PATCH with an optional pre-release \
             (0.2.0-alpha.1), no build metadata"
        ));
    }
    let root = workspace_root()?;
    let (old, files) = rewritten(&root, version)?;
    if old == version {
        println!("[set-version] the workspace is already at {version}");
        return Ok(());
    }
    for (path, text) in &files {
        fs::write(path, text).map_err(|error| format!("could not write {}: {error}", path.display()))?;
    }
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    for manifest in std::iter::once("Cargo.toml").chain(SEPARATE_WORKSPACES.iter().copied()) {
        println!("[set-version] cargo update --workspace --manifest-path {manifest}");
        let status = Command::new(&cargo)
            .args(["update", "--workspace", "--manifest-path"])
            .arg(root.join(manifest))
            .status()
            .map_err(|error| format!("could not run cargo: {error}"))?;
        if !status.success() {
            return Err(format!("`cargo update --workspace` failed for {manifest} ({status})"));
        }
    }
    println!(
        "[set-version] {old} -> {version}: the workspace version, the {} SDK pins, {} separate workspaces, the Node \
         package and their lockfiles; check with `just sdk-package`",
        PUBLISHED.len(),
        SEPARATE_WORKSPACES.len()
    );
    Ok(())
}

/// The root of the workspace `cargo xtask` runs in.
fn workspace_root() -> Result<PathBuf, String> {
    let document: Value = serde_json::from_str(&metadata::json(Path::new("."))?)
        .map_err(|error| format!("invalid metadata JSON: {error}"))?;
    document
        .get("workspace_root")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .ok_or_else(|| "the metadata names no workspace root".to_owned())
}

/// The current workspace version, and the new text of every file under `root` that carries it, at `version`. Nothing is
/// written, so a site that does not hold the current version leaves every file as it was.
fn rewritten(root: &Path, version: &str) -> Result<(String, Vec<(PathBuf, String)>), String> {
    let read = |relative: &str| {
        let path = root.join(relative);
        fs::read_to_string(&path)
            .map(|text| (path.clone(), text))
            .map_err(|error| format!("could not read {}: {error}", path.display()))
    };

    let (path, mut text) = read("Cargo.toml")?;
    let manifest: toml::Table =
        toml::from_str(&text).map_err(|error| format!("invalid TOML in Cargo.toml: {error}"))?;
    let old = manifest
        .get("workspace")
        .and_then(|workspace| workspace.get("package"))
        .and_then(|package| package.get("version"))
        .and_then(toml::Value::as_str)
        .ok_or("the root Cargo.toml has no `[workspace.package] version`")?
        .to_owned();
    text = replace_entry(
        &text,
        "workspace.package",
        "version",
        &format!("\"{old}\""),
        &format!("\"{version}\""),
    )
    .map_err(|error| format!("Cargo.toml: {error}"))?;
    for name in PUBLISHED {
        text = replace_entry(
            &text,
            "workspace.dependencies",
            name,
            &format!("version = \"={old}\""),
            &format!("version = \"={version}\""),
        )
        .map_err(|error| format!("Cargo.toml: {error}"))?;
    }
    let mut files = vec![(path, text)];

    for manifest in SEPARATE_WORKSPACES {
        let (path, text) = read(manifest)?;
        let text = replace_entry(
            &text,
            "package",
            "version",
            &format!("\"{old}\""),
            &format!("\"{version}\""),
        )
        .map_err(|error| format!("{manifest}: {error}"))?;
        files.push((path, text));
    }

    let (path, text) = read(NODE_PACKAGE)?;
    let text = replace_json_version(&text, &old, version).map_err(|error| format!("{NODE_PACKAGE}: {error}"))?;
    files.push((path, text));

    Ok((old, files))
}

/// `text` with `from` replaced by `to` in the one line of the TOML table `[table]` that sets `key`, which must hold
/// `from` once.
fn replace_entry(text: &str, table: &str, key: &str, from: &str, to: &str) -> Result<String, String> {
    let mut current = "";
    let mut found = 0;
    let mut out = String::with_capacity(text.len() + to.len());
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            // A comment, which may quote a version.
        } else if trimmed.starts_with('[') {
            current = trimmed
                .strip_prefix('[')
                .and_then(|header| header.strip_suffix(']'))
                .unwrap_or_default()
                .trim();
        } else if current == table && trimmed.split_once('=').is_some_and(|(name, _)| name.trim() == key) {
            found += 1;
            if line.matches(from).count() != 1 {
                return Err(format!("`{key}` in [{table}] does not hold {from}: {trimmed}"));
            }
            out.push_str(&line.replacen(from, to, 1));
            continue;
        }
        out.push_str(line);
    }
    match found {
        1 => Ok(out),
        0 => Err(format!("no `{key}` in [{table}]")),
        _ => Err(format!("`{key}` is set {found} times in [{table}]")),
    }
}

/// `text` (a `package.json`) with its one `"version"` line moved from `old` to `version`.
fn replace_json_version(text: &str, old: &str, version: &str) -> Result<String, String> {
    let from = format!("\"version\": \"{old}\"");
    let lines = text
        .lines()
        .filter(|line| line.trim_start().starts_with("\"version\":"))
        .count();
    if lines != 1 || text.matches(&from).count() != 1 {
        return Err(format!("expected one line with {from}"));
    }
    Ok(text.replacen(&from, &format!("\"version\": \"{version}\""), 1))
}

/// Whether `version` is a SemVer version crates.io takes: `MAJOR.MINOR.PATCH` with an optional pre-release and no build
/// metadata (crates.io ignores it, so two versions would differ only there).
fn valid(version: &str) -> bool {
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|part| numeric(part))
        && pre.is_none_or(|pre| {
            pre.split('.').all(|identifier| {
                !identifier.is_empty()
                    && identifier.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                    && (!identifier.chars().all(|c| c.is_ascii_digit()) || numeric(identifier))
            })
        })
}

/// A SemVer number: digits with no leading zero.
fn numeric(part: &str) -> bool {
    !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()) && (part == "0" || !part.starts_with('0'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "0.2.0-alpha.0";

    /// A repository with every site at [`OLD`], plus entries that carry the same text and must not change.
    fn repository(root: &Path) {
        let mut manifest = format!(
            "[workspace]\nmembers = []\n\n[workspace.package]\n# version = \"{OLD}\" in a comment\nversion = \"{OLD}\"\n\
             edition = \"2024\"\n\n[workspace.dependencies]\nserde = {{ version = \"1.0.230\" }}\n\
             other = {{ path = \"crates/other\", version = \"={OLD}\" }}\n"
        );
        for name in PUBLISHED {
            manifest.push_str(&format!(
                "{name} = {{ path = \"crates/{name}\", version = \"={OLD}\" }}\n"
            ));
        }
        fs::write(root.join("Cargo.toml"), manifest).unwrap();
        for separate in SEPARATE_WORKSPACES {
            let path = root.join(separate);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(
                path,
                format!(
                    "[package]\nname = \"x\"\nversion = \"{OLD}\"\n\n[dependencies]\n\
                     gnoblin = {{ path = \"../gnoblin\" }}\nother = {{ version = \"{OLD}\" }}\n\n[workspace]\n"
                ),
            )
            .unwrap();
        }
        fs::write(
            root.join(NODE_PACKAGE),
            format!("{{\n  \"name\": \"gnoblin\",\n  \"version\": \"{OLD}\",\n  \"private\": true\n}}\n"),
        )
        .unwrap();
    }

    fn file<'a>(files: &'a [(PathBuf, String)], root: &Path, relative: &str) -> &'a str {
        &files.iter().find(|(path, _)| *path == root.join(relative)).unwrap().1
    }

    #[test]
    fn every_site_moves_and_nothing_else() {
        let root = tempfile::tempdir().unwrap();
        repository(root.path());
        let (old, files) = rewritten(root.path(), "0.2.0-alpha.1").unwrap();
        assert_eq!(old, OLD);
        assert_eq!(files.len(), 2 + SEPARATE_WORKSPACES.len());

        let manifest = file(&files, root.path(), "Cargo.toml");
        assert!(manifest.contains("\nversion = \"0.2.0-alpha.1\"\n"), "{manifest}");
        for name in PUBLISHED {
            assert!(
                manifest.contains(&format!(
                    "{name} = {{ path = \"crates/{name}\", version = \"=0.2.0-alpha.1\" }}"
                )),
                "{name}: {manifest}"
            );
        }
        assert!(
            manifest.contains(&format!("# version = \"{OLD}\" in a comment")),
            "{manifest}"
        );
        assert!(
            manifest.contains(&format!("other = {{ path = \"crates/other\", version = \"={OLD}\" }}")),
            "{manifest}"
        );
        assert_eq!(manifest.matches(OLD).count(), 2, "{manifest}");

        for separate in SEPARATE_WORKSPACES {
            let text = file(&files, root.path(), separate);
            assert!(
                text.contains("[package]\nname = \"x\"\nversion = \"0.2.0-alpha.1\"\n"),
                "{separate}: {text}"
            );
            assert!(
                text.contains(&format!("other = {{ version = \"{OLD}\" }}")),
                "{separate}: {text}"
            );
        }
        assert!(file(&files, root.path(), NODE_PACKAGE).contains("  \"version\": \"0.2.0-alpha.1\",\n"));
    }

    #[test]
    fn a_site_at_another_version_changes_nothing_and_is_named() {
        let root = tempfile::tempdir().unwrap();
        repository(root.path());
        let manifest = root.path().join("Cargo.toml");
        let text = fs::read_to_string(&manifest).unwrap().replace(
            &format!("gnoblin-macros = {{ path = \"crates/gnoblin-macros\", version = \"={OLD}\" }}"),
            "gnoblin-macros = { path = \"crates/gnoblin-macros\", version = \"=0.1.0\" }",
        );
        fs::write(&manifest, text).unwrap();
        let error = rewritten(root.path(), "0.2.0-alpha.1").unwrap_err();
        assert!(
            error.contains("`gnoblin-macros` in [workspace.dependencies]"),
            "{error}"
        );

        repository(root.path());
        let devkit = root.path().join(SEPARATE_WORKSPACES[0]);
        fs::write(&devkit, "[package]\nname = \"x\"\nversion = \"0.1.0\"\n").unwrap();
        let error = rewritten(root.path(), "0.2.0-alpha.1").unwrap_err();
        assert!(error.starts_with(SEPARATE_WORKSPACES[0]), "{error}");
    }

    #[test]
    fn a_missing_pin_is_named() {
        let error = replace_entry(
            "[workspace.dependencies]\nserde = \"1\"\n",
            "workspace.dependencies",
            "gnoblin",
            "a",
            "b",
        )
        .unwrap_err();
        assert_eq!(error, "no `gnoblin` in [workspace.dependencies]");
    }

    #[test]
    fn every_site_of_this_repository_holds_its_version() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let (old, files) = rewritten(&root, "9.9.9").unwrap();
        for (path, text) in &files {
            assert!(text.contains("9.9.9"), "{}", path.display());
            assert_ne!(fs::read_to_string(path).unwrap(), *text, "{}", path.display());
        }
        assert!(valid(&old), "{old}");
    }

    #[test]
    fn only_versions_crates_io_takes_are_valid() {
        for version in ["0.2.0", "0.2.0-alpha.1", "1.10.0-rc.1.x-y", "10.0.0"] {
            assert!(valid(version), "{version}");
        }
        for version in [
            "0.2",
            "0.2.0.1",
            "v0.2.0",
            "01.2.0",
            "0.2.0-",
            "0.2.0-alpha..1",
            "0.2.0-alpha.01",
            "0.2.0+build",
            "",
        ] {
            assert!(!valid(version), "{version}");
        }
    }
}
