//! A plugin's switch, as an edit of `config.kdl`.
//!
//! `config.kdl` is the only control for which plugins run, so the devkit's switch is a change to that file, which the
//! session's configuration watcher reads as it reads a person's edit. The file is read with the session's own parser
//! (`gnoblin-kdl`, includes and all) to find where the plugin's switch is written last:
//!
//! - written in the main file (`name false`, or `enabled false` inside `name { … }`), that value is replaced in place;
//! - written in an included file, or not written at all, `name true` or `name false` is appended to the main file. A
//!   plugin section's shorthand written after the section's block sets its `enabled` and keeps the rest of the block, so
//!   the plugin's settings stay, and an included file the devkit does not own is never touched.
//!
//! The file is read again after the write, and a switch that did not come out as asked is undone and reported. The write
//! is a new file renamed over the old one (the real file, when `config.kdl` is a link), so the watcher never reads half.
//!
//! [`devkit_config`] makes the file a started session reads by default, `devkit.kdl` beside `config.kdl`, which includes
//! `config.kdl`: switches made in the devkit then stay out of the user's own file.

use std::path::{Path, PathBuf};

use gnoblin_kdl::{Node, Options, Span};

/// The file name of the configuration a session the devkit starts reads by default, in the Gnoblin configuration
/// directory.
pub const DEVKIT_CONFIG_NAME: &str = "devkit.kdl";

/// What [`devkit_config`] writes into a new `devkit.kdl`.
pub const DEVKIT_CONFIG_TEXT: &str = "// The configuration of the sessions gnoblin-devkit starts. It reads config.kdl, and the devkit's plugin\n\
// switches are written here, after it, so they stay out of config.kdl.\n\
include \"config.kdl\" optional=true\n";

/// Why a plugin's switch could not be read or written.
#[derive(Debug)]
pub enum SwitchError {
    /// The file could not be read.
    Read {
        /// The file.
        path: PathBuf,
        /// The error.
        error: std::io::Error,
    },
    /// The configuration has an error, so the session does not use it and nothing is written.
    Invalid {
        /// The main file.
        path: PathBuf,
        /// The diagnostics, as the session reports them.
        message: String,
    },
    /// The file could not be written.
    Write {
        /// The file.
        path: PathBuf,
        /// The error.
        error: std::io::Error,
    },
    /// The file was written and read again, and the plugin is not what was asked; the file was put back.
    NotApplied {
        /// The plugin.
        name: String,
        /// What was asked.
        enabled: bool,
    },
}

impl std::fmt::Display for SwitchError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Read { path, error } => write!(formatter, "{} could not be read: {error}", path.display()),
            Self::Invalid { path, message } => write!(
                formatter,
                "{} has an error, so the session does not use it and no switch was written:\n{message}",
                path.display()
            ),
            Self::Write { path, error } => write!(formatter, "{} could not be written: {error}", path.display()),
            Self::NotApplied { name, enabled } => write!(
                formatter,
                "`{name} {enabled}` was written but the file still does not turn {name} {}; the file was put back",
                if *enabled { "on" } else { "off" }
            ),
        }
    }
}

impl std::error::Error for SwitchError {}

/// The default configuration of a started session: `devkit.kdl` in `config_dir`, written with [`DEVKIT_CONFIG_TEXT`]
/// when it is not there. An existing file is left as it is.
///
/// # Errors
///
/// The error of making the directory or writing the file.
pub fn devkit_config(config_dir: &Path) -> std::io::Result<PathBuf> {
    let path = config_dir.join(DEVKIT_CONFIG_NAME);
    if !path.exists() {
        std::fs::create_dir_all(config_dir)?;
        std::fs::write(&path, DEVKIT_CONFIG_TEXT)?;
    }
    Ok(path)
}

/// Whether `config` turns the plugin `name` on: a bundled plugin unless its section says `enabled false`, any other
/// plugin when it has a section that does not.
///
/// # Errors
///
/// [`SwitchError::Read`] or [`SwitchError::Invalid`] when the configuration cannot be read.
pub fn plugin_enabled(config: &Path, name: &str) -> Result<bool, SwitchError> {
    let loaded = load(config)?;
    Ok(enabled_in(&loaded, name))
}

/// Turns the plugin `name` on or off in `config`, as the module docs describe.
///
/// # Errors
///
/// [`SwitchError`] when the file cannot be read, has an error, cannot be written, or does not say what was asked
/// after the write (it is put back then).
pub fn set_plugin_enabled(config: &Path, name: &str, enabled: bool) -> Result<(), SwitchError> {
    let loaded = load(config)?;
    let Some((root, root_text)) = loaded
        .sources
        .files()
        .next()
        .map(|(file, _)| (file, loaded.sources.text(file).to_owned()))
    else {
        return Err(SwitchError::Read {
            path: config.to_path_buf(),
            error: std::io::Error::new(std::io::ErrorKind::NotFound, "the parser read no file"),
        });
    };
    let value = if enabled { "true" } else { "false" };
    let written = loaded
        .nodes
        .iter()
        .find(|node| node.name == name)
        .and_then(switch_span)
        .filter(|span| span.file == root)
        .and_then(|span| {
            let range = span.start..span.start.saturating_add(span.len);
            // The span must hold the boolean as written; anything else is appended over rather than guessed at.
            root_text
                .get(range.clone())
                .filter(|text| matches!(*text, "true" | "false" | "#true" | "#false"))
                .map(|_| format!("{}{value}{}", &root_text[..range.start], &root_text[range.end..]))
        })
        .unwrap_or_else(|| {
            let mut text = root_text.clone();
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&format!("{name} {value}\n"));
            text
        });
    let target = std::fs::canonicalize(config).unwrap_or_else(|_| config.to_path_buf());
    replace(&target, &written)?;
    let applied = match load(config) {
        Ok(again) => enabled_in(&again, name) == enabled,
        Err(_) => false,
    };
    if !applied {
        replace(&target, &root_text)?;
        return Err(SwitchError::NotApplied {
            name: name.to_owned(),
            enabled,
        });
    }
    Ok(())
}

/// Reads `config` with its includes, as the session does.
fn load(config: &Path) -> Result<gnoblin_kdl::Loaded, SwitchError> {
    if let Err(error) = std::fs::metadata(config) {
        return Err(SwitchError::Read {
            path: config.to_path_buf(),
            error,
        });
    }
    let loaded = gnoblin_kdl::load(config, &Options::default());
    if loaded.has_errors() {
        let message = loaded
            .errors()
            .map(|diagnostic| diagnostic.render(&loaded.sources))
            .collect::<Vec<_>>()
            .join("\n");
        return Err(SwitchError::Invalid {
            path: config.to_path_buf(),
            message,
        });
    }
    Ok(loaded)
}

/// Whether the merged top-level nodes of `loaded` turn the plugin `name` on.
fn enabled_in(loaded: &gnoblin_kdl::Loaded, name: &str) -> bool {
    let mut diagnostics = Vec::new();
    let sections = gnoblin_kdl::read_sections(
        &loaded
            .nodes
            .iter()
            .filter(|node| node.name == name)
            .cloned()
            .collect::<Vec<_>>(),
        &[],
        &loaded.sources,
        &mut diagnostics,
    );
    gnoblin_kdl::is_enabled(name, sections.first(), gnoblin_kdl::BUNDLED)
}

/// Where a plugin section's switch is written last: the boolean of `name true`/`name false`, or of `enabled` in its
/// block.
fn switch_span(node: &Node) -> Option<Span> {
    if node.children.is_none() {
        return match node.args.as_slice() {
            [arg] if arg.value.flag().is_ok() => Some(arg.span),
            _ => None,
        };
    }
    match node.child("enabled")?.args.as_slice() {
        [arg] if arg.value.flag().is_ok() => Some(arg.span),
        _ => None,
    }
}

/// Writes `text` to a new file beside `path` and renames it over `path`.
fn replace(path: &Path, text: &str) -> Result<(), SwitchError> {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let part = path.with_file_name(format!(".{file_name}.devkit-part"));
    let written = std::fs::write(&part, text).and_then(|()| std::fs::rename(&part, path));
    written.map_err(|error| {
        let _ = std::fs::remove_file(&part);
        SwitchError::Write {
            path: path.to_path_buf(),
            error,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).expect("the file is written");
        path
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).expect("the file reads")
    }

    #[test]
    fn a_bundled_plugin_is_switched_off_by_appending_and_back_on_in_place() {
        let dir = tempfile::tempdir().expect("a directory");
        let config = file(dir.path(), "config.kdl", "// mine\n");
        assert!(
            plugin_enabled(&config, "window-menu").expect("reads"),
            "bundled: on without a section"
        );
        set_plugin_enabled(&config, "window-menu", false).expect("switched off");
        assert_eq!(read(&config), "// mine\nwindow-menu false\n");
        assert!(!plugin_enabled(&config, "window-menu").expect("reads"));
        set_plugin_enabled(&config, "window-menu", true).expect("switched on");
        assert_eq!(
            read(&config),
            "// mine\nwindow-menu true\n",
            "the same line, changed in place"
        );
    }

    #[test]
    fn an_enabled_key_in_a_block_is_changed_in_place_and_the_settings_stay() {
        let dir = tempfile::tempdir().expect("a directory");
        let config = file(
            dir.path(),
            "config.kdl",
            "dwindle {\n    enabled true\n    ratio 0.6\n}\n",
        );
        set_plugin_enabled(&config, "dwindle", false).expect("switched off");
        assert_eq!(read(&config), "dwindle {\n    enabled false\n    ratio 0.6\n}\n");
    }

    #[test]
    fn a_block_without_a_switch_gets_the_shorthand_after_it_and_keeps_its_settings() {
        let dir = tempfile::tempdir().expect("a directory");
        let config = file(dir.path(), "config.kdl", "dwindle {\n    ratio 0.6\n}");
        set_plugin_enabled(&config, "dwindle", false).expect("switched off");
        let text = read(&config);
        assert_eq!(text, "dwindle {\n    ratio 0.6\n}\ndwindle false\n");
        let loaded = gnoblin_kdl::load(&config, &Options::default());
        let node = loaded.nodes.iter().find(|node| node.name == "dwindle").expect("merged");
        assert!(node.child("ratio").is_some(), "the setting stays: {node:?}");
    }

    #[test]
    fn a_switch_written_in_an_included_file_is_overridden_in_the_main_file_only() {
        let dir = tempfile::tempdir().expect("a directory");
        let included = file(dir.path(), "config.kdl", "window-menu false\n");
        let config = file(dir.path(), DEVKIT_CONFIG_NAME, DEVKIT_CONFIG_TEXT);
        assert!(!plugin_enabled(&config, "window-menu").expect("reads"));
        set_plugin_enabled(&config, "window-menu", true).expect("switched on");
        assert_eq!(
            read(&included),
            "window-menu false\n",
            "the included file is not the devkit's to edit"
        );
        assert!(read(&config).ends_with("include \"config.kdl\" optional=true\nwindow-menu true\n"));
        assert!(plugin_enabled(&config, "window-menu").expect("reads"));
    }

    #[test]
    fn a_configuration_with_an_error_is_not_written() {
        let dir = tempfile::tempdir().expect("a directory");
        let config = file(dir.path(), "config.kdl", "window-menu {\n");
        let error = set_plugin_enabled(&config, "window-menu", false).expect_err("not written");
        assert!(matches!(error, SwitchError::Invalid { .. }), "{error}");
        assert_eq!(read(&config), "window-menu {\n");
        let missing = set_plugin_enabled(&dir.path().join("nothing.kdl"), "window-menu", false).expect_err("no file");
        assert!(matches!(missing, SwitchError::Read { .. }), "{missing}");
    }

    #[test]
    fn a_link_to_the_configuration_stays_a_link() {
        let dir = tempfile::tempdir().expect("a directory");
        let real = file(dir.path(), "real.kdl", "");
        let link = dir.path().join("config.kdl");
        std::os::unix::fs::symlink(&real, &link).expect("a link");
        set_plugin_enabled(&link, "alerts", false).expect("switched off");
        assert!(
            std::fs::symlink_metadata(&link)
                .expect("the link")
                .file_type()
                .is_symlink()
        );
        assert_eq!(read(&real), "alerts false\n");
    }

    #[test]
    fn the_devkit_configuration_is_made_once_and_includes_config_kdl() {
        let dir = tempfile::tempdir().expect("a directory");
        let made = devkit_config(&dir.path().join("gnoblin")).expect("made");
        assert_eq!(read(&made), DEVKIT_CONFIG_TEXT);
        std::fs::write(&made, "alerts false\n").expect("changed");
        assert_eq!(devkit_config(&dir.path().join("gnoblin")).expect("found"), made);
        assert_eq!(read(&made), "alerts false\n", "an existing file is left as it is");
        assert!(
            !plugin_enabled(&made, "alerts").expect("reads"),
            "the file the session reads says alerts is off"
        );
    }
}
