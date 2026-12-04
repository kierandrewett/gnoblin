//! A plugin's name to the file it is loaded from.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::environment::Environment;

/// Where a plugin's file was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The `path` of the plugin's block in `config.kdl`, or a file named on the command line.
    Path,
    /// `$XDG_CONFIG_HOME/gnoblin/plugins`: the user's own.
    User,
    /// `$XDG_DATA_HOME/gnoblin/plugins` or an `$XDG_DATA_DIRS` entry's `gnoblin/plugins`: installed.
    Installed,
    /// `<core libdir>/gnoblin/plugins`: shipped with Gnoblin.
    Bundled,
}

impl Source {
    /// The word `gnoblinctl plugin list` and the log show.
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Path => "path",
            Source::User => "user",
            Source::Installed => "installed",
            Source::Bundled => "bundled",
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The file a plugin is loaded from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundPlugin {
    /// The file.
    pub path: PathBuf,
    /// Where it was found.
    pub source: Source,
    /// Files of the same name later in the search that it replaces (a user's plugin over a bundled one), for the log.
    pub replaces: Vec<PathBuf>,
}

/// Why a plugin's file could not be named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LookupError {
    /// The block's `path` names nothing that is there.
    PathMissing {
        /// The plugin.
        name: String,
        /// The path as written.
        written: String,
        /// The file it resolved to, when it resolved.
        resolved: Option<PathBuf>,
    },
    /// No directory has the plugin.
    NotFound {
        /// The plugin.
        name: String,
        /// The directories searched, in order.
        searched: Vec<PathBuf>,
    },
    /// One directory has the plugin twice, under two of the names a plugin may have.
    Ambiguous {
        /// The plugin.
        name: String,
        /// The files.
        files: Vec<PathBuf>,
    },
}

impl fmt::Display for LookupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LookupError::PathMissing {
                name,
                written,
                resolved: Some(resolved),
            } => write!(
                f,
                "the plugin {name}: its `path \"{written}\"` is {}, which is not a file",
                resolved.display()
            ),
            LookupError::PathMissing {
                name,
                written,
                resolved: None,
            } => write!(
                f,
                "the plugin {name}: its `path \"{written}\"` starts with `~` and there is no home directory"
            ),
            LookupError::NotFound { name, searched } => {
                let places: Vec<String> = searched.iter().map(|dir| dir.display().to_string()).collect();
                write!(
                    f,
                    "the plugin {name} is not installed: no {} in {}; give its block a `path`, or turn it off with `{name} false`",
                    file_names(name).join(" or "),
                    if places.is_empty() {
                        "any plugin directory (none is known)".to_owned()
                    } else {
                        places.join(", ")
                    }
                )
            }
            LookupError::Ambiguous { name, files } => {
                let files: Vec<String> = files.iter().map(|file| file.display().to_string()).collect();
                write!(
                    f,
                    "the plugin {name} is installed twice in one directory: {}; remove one",
                    files.join(" and ")
                )
            }
        }
    }
}

impl std::error::Error for LookupError {}

/// The file names a plugin called `name` may have in a plugin directory: Cargo's `lib<name>.so` (with `-` written `_`) and
/// `<name>.so`. `-` and `_` are one: `window-menu` is `libwindow_menu.so` as Cargo builds it.
pub fn file_names(name: &str) -> Vec<String> {
    let underscored = name.replace('-', "_");
    let mut names = vec![
        format!("lib{underscored}.so"),
        format!("{name}.so"),
        format!("{underscored}.so"),
        format!("lib{name}.so"),
    ];
    let mut seen = Vec::new();
    names.retain(|candidate| {
        let fresh = !seen.contains(candidate);
        seen.push(candidate.clone());
        fresh
    });
    names
}

/// The plugin called `name` in `dir`: none, one file, or the error that names two.
///
/// # Errors
///
/// [`LookupError::Ambiguous`] when two of its [`file_names`] are files there.
pub fn find_in(dir: &Path, name: &str) -> Result<Option<PathBuf>, LookupError> {
    let files: Vec<PathBuf> = file_names(name)
        .into_iter()
        .map(|file| dir.join(file))
        .filter(|path| path.is_file())
        .collect();
    match files.len() {
        0 => Ok(None),
        1 => Ok(files.into_iter().next()),
        _ => Err(LookupError::Ambiguous {
            name: name.to_owned(),
            files,
        }),
    }
}

/// The directories a plugin with no `path` is searched for in, first match first, each with its source.
pub fn search_dirs(environment: &Environment) -> Vec<(Source, PathBuf)> {
    let mut dirs: Vec<(Source, PathBuf)> = Vec::new();
    if let Some(user) = environment.user_dir() {
        dirs.push((Source::User, user));
    }
    dirs.extend(
        environment
            .installed_dirs()
            .into_iter()
            .map(|dir| (Source::Installed, dir)),
    );
    if let Some(bundled) = environment.bundled_dir() {
        dirs.push((Source::Bundled, bundled));
    }
    dirs
}

/// The file the plugin `name` is loaded from: its `path` when it has one (`~/` expanded, a relative path against the
/// environment's working directory), else the first of [`search_dirs`] that has it. The first match wins; the matches after it are
/// in [`FoundPlugin::replaces`].
///
/// # Errors
///
/// [`LookupError`]: the `path` names no file, no directory has the plugin, or one directory has it twice.
pub fn find(environment: &Environment, name: &str, path: Option<&str>) -> Result<FoundPlugin, LookupError> {
    if let Some(written) = path {
        let resolved = environment.expand_home(written).map(|path| environment.absolute(&path));
        return match resolved {
            Some(file) if file.is_file() => Ok(FoundPlugin {
                path: file,
                source: Source::Path,
                replaces: Vec::new(),
            }),
            resolved => Err(LookupError::PathMissing {
                name: name.to_owned(),
                written: written.to_owned(),
                resolved,
            }),
        };
    }
    let dirs = search_dirs(environment);
    let mut found: Option<FoundPlugin> = None;
    for (source, dir) in &dirs {
        let Some(file) = find_in(dir, name)? else {
            continue;
        };
        match &mut found {
            Some(first) => first.replaces.push(file),
            None => {
                found = Some(FoundPlugin {
                    path: file,
                    source: *source,
                    replaces: Vec::new(),
                });
            }
        }
    }
    found.ok_or_else(|| LookupError::NotFound {
        name: name.to_owned(),
        searched: dirs.into_iter().map(|(_, dir)| dir).collect(),
    })
}
