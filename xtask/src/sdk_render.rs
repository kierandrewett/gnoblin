//! `cargo xtask sdk-render [--check]`: the generated part of the `gnoblin` crate, rendered once and committed.
//!
//! The typed classes, the schema's names and the error kinds of the SDK are a pure function of the schema files and the ABI crates
//! (`gnoblin_sdkgen::sdk_files`). They are rendered here into `crates/gnoblin/src/generated` and committed, so a plugin's build runs no
//! generator and `gnoblin` has no build dependency on `gnoblin-sdkgen`, `gnoblin-schema` or `gnoblin-types`. A change to a schema file
//! or an ABI crate shows up in review as the change it makes to the API.
//!
//! - with no flag, it writes the files (formatted by the pinned `rustfmt`) and removes any other file in the folder;
//! - `--check` writes nothing and fails when a file differs from what the generator renders now, is missing, or is not one the
//!   generator renders. `cargo xtask gen-sdks --check` and `cargo xtask sdk-check` run the same check.

use std::fs;
use std::path::Path;
use std::process::ExitCode;

use gnoblin_sdkgen::{RENDER_COMMAND, SDK_DIR, SdkSpec, sdk_files};

pub fn run(args: &[String]) -> ExitCode {
    let result = match args {
        [] => write(Path::new(".")),
        [flag] if flag == "--check" => check(Path::new(".")).map(|problems| {
            if problems.is_empty() {
                println!("[sdk-render] {SDK_DIR} is what the generator renders");
                return true;
            }
            for problem in &problems {
                eprintln!("[sdk-render] {problem}");
            }
            eprintln!(
                "[sdk-render] the generated files of the gnoblin crate are stale; run `{RENDER_COMMAND}` and commit"
            );
            false
        }),
        _ => {
            eprintln!("usage: cargo xtask sdk-render [--check]");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("[sdk-render] {error}");
            ExitCode::from(2)
        }
    }
}

/// Writes the files and removes any other file of the folder.
fn write(root: &Path) -> Result<bool, String> {
    let files = sdk_files(&SdkSpec::load(root)?, &root.join("rustfmt.toml"))?;
    let dir = root.join(SDK_DIR);
    fs::create_dir_all(&dir).map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
    for name in present(&dir)? {
        if !files.iter().any(|(file, _)| *file == name) {
            let path = dir.join(&name);
            fs::remove_file(&path).map_err(|error| format!("cannot remove {}: {error}", path.display()))?;
            println!("[sdk-render] removed {}", path.display());
        }
    }
    let written = gnoblin_sdkgen::write_files(&dir, &files)?;
    for name in &written {
        println!("[sdk-render] wrote {}", dir.join(name).display());
    }
    println!(
        "[sdk-render] {} of {} files changed in {SDK_DIR}",
        written.len(),
        files.len()
    );
    Ok(true)
}

/// Every way the committed files differ from a render now, one line each.
pub fn check(root: &Path) -> Result<Vec<String>, String> {
    let files = sdk_files(&SdkSpec::load(root)?, &root.join("rustfmt.toml"))?;
    let dir = root.join(SDK_DIR);
    let mut problems = Vec::new();
    for (name, text) in &files {
        match fs::read_to_string(dir.join(name)) {
            Ok(committed) if committed == *text => {}
            Ok(_) => problems.push(format!("{SDK_DIR}/{name} differs from what the generator renders")),
            Err(error) => problems.push(format!("{SDK_DIR}/{name} cannot be read: {error}")),
        }
    }
    for name in present(&dir).unwrap_or_default() {
        if !files.iter().any(|(file, _)| *file == name) {
            problems.push(format!("{SDK_DIR}/{name} is not a file the generator renders"));
        }
    }
    Ok(problems)
}

/// The names of the files in `dir`, sorted.
fn present(dir: &Path) -> Result<Vec<String>, String> {
    let entries = fs::read_dir(dir).map_err(|error| format!("cannot read {}: {error}", dir.display()))?;
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The committed files are what the generator renders now: the same check CI runs, so a schema or ABI change that was not
    /// rendered fails here too.
    #[test]
    fn the_committed_sdk_files_are_fresh() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        assert_eq!(check(&root).expect("the generator renders"), Vec::<String>::new());
    }
}
