//! What `$XDG_CONFIG_HOME/gnoblin/config.kdl` says about the shell.
//!
//! The file is read through `gnoblin-kdl`, so includes and globs work as they do for the compositor, but only the `plugins`
//! block is looked at:
//!
//! ```kdl
//! plugins isolate=#true {          // run the shell in a guardian-supervised child
//!     stock
//!     tiler                        // an entry that names an installed shell makes it the default
//!     shell path="~/dev/tiler/shell.py"   // or a file: absolute, `~/...`, or relative to the directory holding config.kdl
//! }
//! ```
//!
//! An entry named `shell` with `path=` names the shell's file and wins. Otherwise the first entry (in load order) whose name is
//! an installed shell is the default; entries that are stock plugins, that have a `path=` or a `command`, or that name no
//! installed shell are plugins and are none of discovery's business. Key chords are not canonicalised on this read, so a bad
//! `bind` chord cannot stop a login: the compositor reads the same file with them checked, and says what is wrong.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use gnoblin_kdl::{Diagnostic, Options, STOCK_PLUGINS, Severity, Sources, Span, load};

use crate::discover::Warning;

/// What `config.kdl` says about the shell.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShellConfig {
    /// Whether the file has a `plugins` block at all.
    pub section: bool,
    /// The `path=` of the `shell` entry: a file, as written (unexpanded).
    pub path: Option<String>,
    /// The names of the entries that could be an installed shell, in load order.
    pub names: Vec<String>,
    /// `isolate=`: run the shell in a guardian-supervised child. On the `shell` entry when it has one, else on the block.
    pub isolate: Option<bool>,
    /// One line for each thing that did not stop the read and is worth a log line.
    pub warnings: Vec<Warning>,
}

/// `config.kdl` exists and cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError {
    /// The file.
    pub path: PathBuf,
    /// What is wrong with it, with the place of each problem: one line each.
    pub message: String,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ConfigError {}

/// Read what the `config.kdl` at `path` says about the shell. `home` is what `~/` in an include path expands to.
///
/// `Ok(None)` when the file is not there: a missing file is the normal case, not an error.
///
/// # Errors
///
/// [`ConfigError`] when the file or a file it includes cannot be read or parsed, or when the `plugins` block is wrong.
pub fn read_shell_config(path: &Path, home: Option<&Path>) -> Result<Option<ShellConfig>, ConfigError> {
    if let Err(error) = fs::metadata(path)
        && matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
    {
        return Ok(None);
    }
    let options = Options {
        home: home.map(Path::to_path_buf),
        canonicalise_chords: false,
        ..Options::default()
    };
    let loaded = load(path, &options);
    if loaded.has_errors() {
        let directory = path.parent().unwrap_or(Path::new("/"));
        let errors: Vec<&Diagnostic> = loaded.errors().collect();
        let mut lines: Vec<String> = errors
            .iter()
            .take(3)
            .map(|error| place(directory, &error.render(&loaded.sources)))
            .collect();
        if errors.len() > 3 {
            lines.push(format!("... and {} more errors", errors.len() - 3));
        }
        return Err(ConfigError {
            path: path.to_path_buf(),
            message: lines.join("\n"),
        });
    }
    let mut config = ShellConfig::default();
    warn(&loaded.diagnostics, &loaded.sources, path, &mut config.warnings);
    let Some(plugins) = &loaded.plugins else {
        return Ok(Some(config));
    };
    config.section = true;
    config.isolate = plugins.isolate;
    for entry in &plugins.entries {
        if entry.name == "shell" {
            match &entry.path {
                Some(file) => {
                    config.path = Some(file.clone());
                    if entry.isolate.is_some() {
                        config.isolate = entry.isolate;
                    }
                }
                None => config.warnings.push(Warning {
                    source: loaded.sources.path(entry.span.file).to_path_buf(),
                    message: format!(
                        "{}: the `shell` entry has no `path=`, so it names no shell",
                        position(&loaded.sources, entry.span)
                    ),
                }),
            }
            continue;
        }
        let a_shell_could_be_named = entry.path.is_none()
            && entry.command.is_none()
            && !STOCK_PLUGINS.contains(&entry.name.as_str())
            && !config.names.contains(&entry.name);
        if a_shell_could_be_named {
            config.names.push(entry.name.clone());
        }
    }
    Ok(Some(config))
}

/// A rendered diagnostic with the directory of `config.kdl` in front, unless it already names an absolute file.
fn place(directory: &Path, rendered: &str) -> String {
    directory.join(rendered).display().to_string()
}

/// `line:column` of a span.
fn position(sources: &Sources, span: Span) -> String {
    let at = sources.position(span);
    format!("{}:{}", at.line, at.column)
}

fn warn(diagnostics: &[Diagnostic], sources: &Sources, path: &Path, into: &mut Vec<Warning>) {
    for found in diagnostics.iter().filter(|found| found.severity == Severity::Warning) {
        let (source, message) = match (&found.span, &found.file) {
            (Some(span), _) => (
                sources.path(span.file).to_path_buf(),
                format!("{}: {}", position(sources, *span), found.message),
            ),
            (None, Some(file)) => (file.clone(), found.message.clone()),
            (None, None) => (path.to_path_buf(), found.message.clone()),
        };
        into.push(Warning { source, message });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_text(text: &str) -> Result<Option<ShellConfig>, ConfigError> {
        let directory = tempfile::tempdir().expect("a directory");
        let file = directory.path().join("config.kdl");
        fs::write(&file, text).expect("the file");
        read_shell_config(&file, Some(directory.path()))
    }

    fn read_ok(text: &str) -> ShellConfig {
        read_text(text).expect("valid").expect("there")
    }

    #[test]
    fn an_entry_naming_a_shell_is_a_candidate_name() {
        let config = read_ok("plugins {\n    stock\n    tiler\n}\n");
        assert!(config.section);
        assert_eq!(config.names, vec!["tiler".to_owned()]);
        assert_eq!(config.path, None);
    }

    #[test]
    fn the_shell_entry_gives_the_path() {
        let config = read_ok("plugins {\n    shell path=\"~/s.py\" isolate=#true\n}\n");
        assert_eq!(config.path.as_deref(), Some("~/s.py"));
        assert_eq!(config.isolate, Some(true));
        assert!(config.names.is_empty());
    }

    #[test]
    fn isolate_on_the_block_applies_without_a_shell_entry() {
        let config = read_ok("plugins isolate=#true {\n    stock\n}\n");
        assert_eq!(config.isolate, Some(true));
    }

    #[test]
    fn plugins_with_a_path_or_a_command_are_not_shells() {
        let config = read_ok(
            "plugins {\n    mine path=\"/x/libmine.so\"\n    prog {\n        command \"uv\" \"run\" \"p.py\"\n    }\n    floating\n}\n",
        );
        assert!(config.names.is_empty(), "{:?}", config.names);
    }

    #[test]
    fn a_shell_entry_without_a_path_warns() {
        let config = read_ok("plugins {\n    shell\n}\n");
        assert_eq!(config.path, None);
        assert!(config.names.is_empty());
        assert_eq!(config.warnings.len(), 1, "{:?}", config.warnings);
        assert!(
            config.warnings[0].message.contains("no `path=`"),
            "{:?}",
            config.warnings
        );
    }

    #[test]
    fn a_file_without_a_plugins_block_has_no_section() {
        let config = read_ok("master {\n    ratio 0.6\n}\n");
        assert!(!config.section);
        assert_eq!(config, ShellConfig::default());
    }

    #[test]
    fn the_shell_is_read_through_includes() {
        let directory = tempfile::tempdir().expect("a directory");
        fs::create_dir_all(directory.path().join("conf.d")).expect("conf.d");
        fs::write(
            directory.path().join("conf.d/10-shell.kdl"),
            "plugins {\n    tiler\n}\n",
        )
        .expect("the include");
        let file = directory.path().join("config.kdl");
        fs::write(&file, "include \"conf.d/*.kdl\"\n").expect("the file");
        let config = read_shell_config(&file, None).expect("valid").expect("there");
        assert_eq!(config.names, vec!["tiler".to_owned()]);
    }

    #[test]
    fn a_bad_key_chord_does_not_stop_the_read() {
        let config = read_ok("binds {\n    Super+NoSuchKey { spawn \"x\"; }\n}\nplugins {\n    tiler\n}\n");
        assert_eq!(config.names, vec!["tiler".to_owned()]);
    }

    #[test]
    fn a_syntax_error_names_its_place() {
        let error = read_text("plugins {\n").expect_err("not KDL");
        assert!(error.message.contains("config.kdl:"), "{error}");
    }

    #[test]
    fn a_missing_file_is_not_an_error() {
        let directory = tempfile::tempdir().expect("a directory");
        assert_eq!(read_shell_config(&directory.path().join("config.kdl"), None), Ok(None));
    }

    #[test]
    fn an_unreadable_path_is_an_error() {
        let directory = tempfile::tempdir().expect("a directory");
        let error = read_shell_config(directory.path(), None).expect_err("a directory is not a file");
        assert!(error.message.contains("cannot read it"), "{error}");
    }

    #[test]
    fn a_missing_include_is_an_error() {
        let error = read_text("include \"nowhere.kdl\"\n").expect_err("missing include");
        assert!(error.message.contains("config.kdl:1:1"), "{error}");
    }
}
