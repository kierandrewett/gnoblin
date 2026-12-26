//! `cargo xtask docs-examples`: the command the documentation build runs to check the examples of its pages.
//!
//! # `docs-examples`
//!
//! Checks every fenced Rust example (see `docs_blocks`) of a page of `docs/` or of `infra/site/reference-src/`, and every
//! Rust schema example, against the SDK: `cargo check` of one module per example in a crate that depends on `gnoblin`, the one crate a
//! plugin names. Passing proves the example parses, resolves and type- and borrow-checks against the SDK crates. Nothing is linked or run:
//! whether an example does the right thing in a session is what the example plugins of `examples/` and their tests prove. A failure names
//! the page and the line in it: `docs/guides/shortcuts.md:14:9: rust: error[E0425]: ...`.
//!
//! A fence with `skip="reason"` stays on the page and out of the check; the run lists every skip with its reason.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use crate::docs_blocks::{self, Example};

const USAGE: &str = "usage: cargo xtask docs-examples [--out DIR] [PAGE.md ...]";

/// Where the check keeps its scratch crate, under the ignored `target/`.
const SCRATCH: &str = "target/docs-examples";
/// The Markdown the API reference renders besides `docs/`: its Rust examples are checked like a page's.
const REFERENCE_SRC: &str = "infra/site/reference-src";

/// The paths a plugin author must not be taught. The closer a name is to the root of a package, the more public it is: the classes of the
/// object model are written in `objects` modules and re-exported at the root, and the pages and the examples name the root. The rest is
/// plumbing: the one path of every host-layer item the core's guest libraries use (`gnoblin::host`; a plugin names `gnoblin::Host`,
/// `gnoblin::tree`, `gnoblin::input` and `gnoblin::process`), the entry macro's support module and the library handle the std library
/// attaches with. A plugin names the `gnoblin` crate and nothing under it: `gnoblin_core` and `gnoblin_std` are the halves that crate
/// re-exports.
const INTERNAL_PATHS: &[&str] = &[
    "gnoblin_core",
    "gnoblin_std",
    "gnoblin::host",
    "gnoblin::__private",
    "gnoblin::objects",
    "gnoblin::stdlib::objects",
    "gnoblin::stdlib::Std",
];

/// Whether `line` names `path` as a whole path: `gnoblin_std::Std` is named by `gnoblin_std::Std::open` and not by
/// `gnoblin_std::StdError`.
fn names_path(line: &str, path: &str) -> bool {
    let ends_a_name = path.ends_with(|last: char| last.is_alphanumeric() || last == '_');
    line.match_indices(path).any(|(at, _)| {
        !ends_a_name
            || line[at + path.len()..]
                .chars()
                .next()
                .is_none_or(|next| !(next.is_alphanumeric() || next == '_'))
    })
}

/// The lines of `text` that name an internal path, as `where:line: text`.
fn internal_lines(place: &str, text: &str) -> Vec<String> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| INTERNAL_PATHS.iter().any(|path| names_path(line, path)))
        .map(|(at, line)| format!("{place}:{}: names an internal path: {}", at + 1, line.trim()))
        .collect()
}

/// The lines of the Rust fences of a page that name an internal path, whatever the fence is inside of (a list, a quote).
fn internal_lines_in_page(place: &str, text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut open: Option<bool> = None;
    for (at, line) in text.lines().enumerate() {
        if let Some(info) = line.trim_start().strip_prefix("```") {
            open = match open {
                Some(_) => None,
                None => Some(info.split_whitespace().next() == Some("rust")),
            };
        } else if open == Some(true) && INTERNAL_PATHS.iter().any(|path| names_path(line, path)) {
            found.push(format!("{place}:{}: names an internal path: {}", at + 1, line.trim()));
        }
    }
    found
}

/// Every place a plugin author reads code: the code of every page of `docs/` and `infra/site/reference-src/` and the plugins of `examples/`.
/// None of them may name an internal path of the SDK.
fn internal_imports(repo: &Path) -> Result<Vec<String>, String> {
    let mut found = Vec::new();
    let docs = repo.join("docs");
    let reference = repo.join(REFERENCE_SRC);
    let mut pages = Vec::new();
    pages_under(&docs, &docs, &mut pages)?;
    pages_under(&reference, &reference, &mut pages)?;
    for page in pages {
        let text = fs::read_to_string(&page).map_err(|error| format!("cannot read {}: {error}", page.display()))?;
        let place = page.strip_prefix(repo).unwrap_or(&page).display().to_string();
        found.extend(internal_lines_in_page(&place, &text));
    }
    let mut sources = Vec::new();
    plugin_sources(&repo.join("examples"), &mut sources)?;
    for source in sources {
        let text = fs::read_to_string(&source).map_err(|error| format!("cannot read {}: {error}", source.display()))?;
        let place = source.strip_prefix(repo).unwrap_or(&source).display().to_string();
        if HOST_LAYER_EXAMPLES.iter().any(|example| place.starts_with(example)) {
            continue;
        }
        found.extend(internal_lines(&place, &text));
    }
    Ok(found)
}

/// The shipped examples that teach the host layer on purpose, because the object model has no counterpart of what they show (kept state,
/// adopted nodes and posters across a reload).
const HOST_LAYER_EXAMPLES: [&str; 1] = ["examples/10-hot-reload"];

/// The Rust sources under `dir`, without descending into a `target` directory.
fn plugin_sources(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries {
        let path = entry
            .map_err(|error| format!("cannot list {}: {error}", dir.display()))?
            .path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name != "target") {
                plugin_sources(&path, out)?;
            }
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

/// One thing a checker said about an example.
#[derive(Debug, PartialEq, Eq)]
struct Finding {
    /// The line of the example's code, counted from 1; 0 when the tool named none.
    line: usize,
    column: usize,
    message: String,
}

/// An example with the name its scratch file has.
struct Unit<'a> {
    id: String,
    example: &'a Example,
}

fn unit_id(example: &Example) -> String {
    let page = example.page.trim_end_matches(".md").replace(['/', '-', '.', ':'], "_");
    format!("p_{page}_L{}", example.fence_line)
}

fn pages_under(docs: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|error| format!("cannot read {}: {error}", dir.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            if path != docs.join("public") {
                pages_under(docs, &path, out)?;
            }
        } else if path.extension().is_some_and(|extension| extension == "md") {
            out.push(path);
        }
    }
    Ok(())
}

/// The `docs-examples` command.
pub fn run_examples(args: &[String]) -> ExitCode {
    match examples_command(args) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("[docs-examples] {error}");
            ExitCode::from(2)
        }
    }
}

fn examples_command(args: &[String]) -> Result<ExitCode, String> {
    let mut out: Option<PathBuf> = None;
    let mut files: Vec<PathBuf> = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--out" => {
                out = Some(PathBuf::from(
                    iter.next().ok_or_else(|| format!("--out needs a directory\n{USAGE}"))?,
                ))
            }
            flag if flag.starts_with("--") => return Err(format!("unexpected argument `{flag}`\n{USAGE}")),
            file => files.push(PathBuf::from(file)),
        }
    }

    let repo = std::env::current_dir().map_err(|error| format!("cannot read the working directory: {error}"))?;
    let docs = repo.join("docs");
    let reference = repo.join(REFERENCE_SRC);
    if files.is_empty() {
        pages_under(&docs, &docs, &mut files)?;
        pages_under(&reference, &reference, &mut files)?;
    }
    let mut examples: Vec<Example> = Vec::new();
    let mut problems = Vec::new();
    for file in &files {
        let path = if file.exists() { file.clone() } else { docs.join(file) };
        let absolute = path
            .canonicalize()
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let page = absolute
            .strip_prefix(&repo)
            .ok()
            .filter(|page| page.starts_with("docs") || page.starts_with(REFERENCE_SRC))
            .ok_or_else(|| format!("{} is not a page under docs/ or {REFERENCE_SRC}/", file.display()))?
            .to_string_lossy()
            .into_owned();
        let text =
            fs::read_to_string(&absolute).map_err(|error| format!("cannot read {}: {error}", absolute.display()))?;
        let (found, mistakes) = docs_blocks::examples(&page, &text);
        examples.extend(found);
        problems.extend(mistakes);
    }
    examples.extend(schema_examples(&repo)?);
    if !problems.is_empty() {
        for problem in &problems {
            eprintln!("{problem}");
        }
        eprintln!(
            "[docs-examples] {} problem(s) in the markup of the Rust blocks",
            problems.len()
        );
        return Ok(ExitCode::FAILURE);
    }
    if examples.is_empty() {
        println!("[docs-examples] no Rust blocks in {} page(s)", files.len());
        return Ok(ExitCode::SUCCESS);
    }

    let internal = internal_imports(&repo)?;
    if !internal.is_empty() {
        for line in &internal {
            eprintln!("{line}");
        }
        eprintln!(
            "[docs-examples] {} import(s) of an internal path: pages, examples and starters teach the root paths",
            internal.len()
        );
        return Ok(ExitCode::FAILURE);
    }

    let dir = out.unwrap_or_else(|| repo.join(SCRATCH));
    for example in examples.iter().filter(|example| example.skip.is_some()) {
        println!(
            "[docs-examples] skipped {}:{}: {}",
            example.page,
            example.fence_line,
            example.skip.as_deref().unwrap_or_default()
        );
    }
    let units: Vec<Unit<'_>> = examples
        .iter()
        .filter(|example| example.skip.is_none())
        .map(|example| Unit {
            id: unit_id(example),
            example,
        })
        .collect();
    if units.is_empty() {
        println!("[docs-examples] no Rust examples to check");
        return Ok(ExitCode::SUCCESS);
    }
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|error| format!("cannot clear {}: {error}", dir.display()))?;
    }
    fs::create_dir_all(&dir).map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
    let findings = check_rust(&repo, &dir, &units)?;
    let mut bad = 0;
    for (id, found) in &findings {
        let Some(unit) = units.iter().find(|unit| &unit.id == id) else {
            continue;
        };
        bad += 1;
        for finding in found {
            let line = if finding.line == 0 {
                unit.example.fence_line
            } else {
                unit.example.fence_line + finding.line
            };
            println!(
                "{}:{line}:{}: rust: {}",
                unit.example.page,
                finding.column.max(1),
                finding.message
            );
        }
    }
    if let Some(other) = findings.get("") {
        bad += 1;
        for finding in other {
            println!("rust: {}", finding.message);
        }
    }
    println!("[docs-examples] {} example(s) checked, {bad} failed", units.len());
    Ok(if bad > 0 { ExitCode::FAILURE } else { ExitCode::SUCCESS })
}

/// The findings of one run, by the id of the example they belong to. Findings that belong to no example (the tool itself failed) are under `""`.
type Findings = BTreeMap<String, Vec<Finding>>;

fn check_rust(repo: &Path, dir: &Path, units: &[Unit<'_>]) -> Result<Findings, String> {
    let sources = dir.join("src/examples");
    fs::create_dir_all(&sources).map_err(|error| format!("cannot create {}: {error}", sources.display()))?;
    let mut lib = String::from(
        "//! Written by `cargo xtask docs-examples`: one module for each Rust example of the documentation.\n#![allow(dead_code, unused, clippy::all)]\n\n",
    );
    for unit in units {
        let path = sources.join(format!("{}.rs", unit.id));
        fs::write(&path, &unit.example.code).map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        lib.push_str(&format!("#[path = \"examples/{}.rs\"]\nmod {};\n", unit.id, unit.id));
    }
    fs::write(dir.join("src/lib.rs"), lib).map_err(|error| format!("cannot write the crate: {error}"))?;
    let crates = repo.join("crates");
    // The SDK with every library a page may teach: std (its default feature) and the services library (`services`).
    let manifest = format!(
        "[package]\nname = \"gnoblin-docs-examples\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[lib]\npath = \"src/lib.rs\"\n\n[dependencies]\ngnoblin = {{ path = {sdk:?}, features = [\"services\"] }}\nserde_json = \"1\"\n\n# A workspace of its own: the crate is built beside the repository, not in it.\n[workspace]\n",
        sdk = crates.join("gnoblin").display().to_string(),
    );
    fs::write(dir.join("Cargo.toml"), manifest).map_err(|error| format!("cannot write the manifest: {error}"))?;
    // The same versions of every dependency as the workspace builds with.
    fs::copy(repo.join("Cargo.lock"), dir.join("Cargo.lock"))
        .map_err(|error| format!("cannot copy Cargo.lock: {error}"))?;
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command
        .args([
            "check",
            "--lib",
            "--color",
            "never",
            "--message-format",
            "short",
            "--manifest-path",
        ])
        .arg(dir.join("Cargo.toml"))
        .current_dir(repo);
    if std::env::var_os("CARGO_TARGET_DIR").is_none() {
        // The checks share the target directory of the workspace, so the SDK crates build once.
        command.env("CARGO_TARGET_DIR", repo.join("target/docs-examples-build"));
    }
    let output = command.output().map_err(|error| format!("cannot run cargo: {error}"))?;
    let text = String::from_utf8_lossy(&output.stderr);
    let mut findings = parse_rustc(&text);
    if !output.status.success() && findings.is_empty() {
        findings.entry(String::new()).or_default().push(Finding {
            line: 0,
            column: 0,
            message: format!("cargo check failed: {text}"),
        });
    }
    Ok(findings)
}

/// `cargo check --message-format short` writes `path:line:col: error[E0425]: message` for each diagnostic, and a final summary line.
fn parse_rustc(text: &str) -> Findings {
    let mut findings = Findings::new();
    for line in text.lines() {
        let Some((position, message)) = line.split_once(": error") else {
            continue;
        };
        let mut parts = position.rsplitn(3, ':');
        let (Some(column), Some(row), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let id = Path::new(path)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        let known = id.starts_with("p_");
        findings
            .entry(if known { id } else { String::new() })
            .or_default()
            .push(Finding {
                line: if known { row.parse().unwrap_or(0) } else { 0 },
                column: column.parse().unwrap_or(0),
                message: if known {
                    format!("error{message}")
                } else {
                    line.to_owned()
                },
            });
    }
    findings
}

/// The Rust examples the schema files carry (`example` on a class, property, method or signal of a library's catalog), as the examples of a
/// page are. They are named `schema:<namespace>.<class>[.<member>]` where a page's name goes.
fn schema_examples(repo: &Path) -> Result<Vec<Example>, String> {
    let spec = gnoblin_sdkgen::SdkSpec::load(repo)?;
    let mut found = Vec::new();
    let mut add = |name: String, notes: &gnoblin_schema::Notes| {
        let Some(example) = notes.example.as_ref() else {
            return;
        };
        found.push(Example {
            page: name,
            fence_line: 0,
            code: example.rust.clone(),
            skip: None,
        });
    };
    for schema in spec.objects.schemas().iter().filter(|schema| schema.local) {
        for object in schema.objects.iter().filter(|object| object.augment_of.is_none()) {
            let at = |member: Option<&str>| match member {
                Some(member) => format!("schema:{}.{}.{member}", schema.namespace, object.name),
                None => format!("schema:{}.{}", schema.namespace, object.name),
            };
            add(at(None), &object.notes);
            for property in &object.properties {
                add(at(Some(&property.name)), &property.notes);
            }
            for method in &object.methods {
                add(at(Some(&method.name)), &method.notes);
            }
            for signal in &object.signals {
                add(at(Some(&signal.name)), &signal.notes);
            }
        }
    }
    Ok(found)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_or_example_that_names_an_internal_path_is_refused() {
        let taught = "use gnoblin::host::Host;\nfn main() {}\n";
        let found = internal_lines("docs/x.md", taught);
        assert_eq!(found.len(), 1);
        assert!(found[0].starts_with("docs/x.md:1:"), "{found:?}");
        for line in [
            "use gnoblin::__private::entry;",
            "use gnoblin::objects::Client;",
            "use gnoblin::stdlib::objects::Workspace;",
            "let std = gnoblin::stdlib::Std::open(host)?;",
            "use gnoblin_core::Gnoblin;",
            "use gnoblin_core as gnoblin;",
            "use gnoblin_std::prelude::*;",
            "fn main(g: &Gnoblin) -> gnoblin_std::Result<()> {",
        ] {
            assert_eq!(internal_lines("a.rs", line).len(), 1, "{line}");
        }
    }

    #[test]
    fn the_root_paths_are_not_refused() {
        // The root paths, prose that merely says `host`, and a longer name that starts like an internal one, are fine.
        let rust = "use gnoblin::{Client, Gnoblin};\n// the host of the session\nuse gnoblin::stdlib::StdError;\nuse gnoblin::stdlib::prelude::*;\nuse gnoblin_core_abi::ABI_MAJOR;";
        assert!(internal_lines("a.rs", rust).is_empty());
    }

    #[test]
    fn the_pages_the_examples_and_the_starters_name_no_internal_path() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        assert_eq!(internal_imports(&repo).expect("the sources read"), Vec::<String>::new());
    }

    #[test]
    fn a_fenced_block_that_names_an_internal_path_is_found_at_the_top_and_in_a_list() {
        let page = "```rust\nuse gnoblin_core::host::Host;\n```\n\n- item\n\n  ```rust\n  use gnoblin::objects::Client;\n  ```\n\n```text\ngnoblin_core::host::Host in prose\n```\n";
        let found = internal_lines_in_page("docs/x.md", page);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(
            found[0].starts_with("docs/x.md:2:") && found[1].starts_with("docs/x.md:8:"),
            "{found:?}"
        );
    }

    #[test]
    fn a_rustc_diagnostic_is_found_in_its_example() {
        let text = "src/examples/p_a_L7.rs:3:9: error[E0425]: cannot find value `x` in this scope\nerror: could not compile `gnoblin-docs-examples` (lib) due to 1 previous error\n";
        let findings = parse_rustc(text);
        assert_eq!((findings["p_a_L7"][0].line, findings["p_a_L7"][0].column), (3, 9));
    }
}
