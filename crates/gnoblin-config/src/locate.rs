//! The one place that decides which file is the configuration.
//!
//! 1. `$XDG_CONFIG_HOME/gnoblin/config.kdl`, when it exists. It is the configuration, and the file the last accepted document is
//!    kept for (the last-good store is keyed by its path). The answer does not depend on which shell runs, and a `config.kdl`
//!    that cannot be read is still the answer: the loader says what is wrong with it.
//! 2. Without one, the shell that discovery selects (`gnoblin-plugin-lookup`, which owns the tiers and the error text). The core
//!    commits what the shell wrote to the settings; the file the document is kept for is that shell.
//! 3. When discovery finds no shell at all (the session runs its built-in desktop), the answer is the `config.kdl` a new user
//!    creates, and [`ConfigPath::exists`] is false: the session starts from the built-in configuration.
//!
//! The environment is passed in rather than read from the process: `set_var` is unsafe in edition 2024 and this
//! workspace forbids unsafe, so a test supplies an [`Environment`] instead of mutating the test runner's environment.
//!
//! This is also the only module that looks at the filesystem before a document exists: the answer includes whether
//! the file is there, which is what tells the session to start from the built-in configuration on first login.

use std::path::{Path, PathBuf};

use gnoblin_plugin_lookup::{DiscoveryError, Request, discover};
/// The environment a lookup reads, and the tier of the lookup that chose the file.
pub use gnoblin_plugin_lookup::{Environment, Tier};

/// The selected configuration file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigPath {
    path: PathBuf,
    tier: Option<Tier>,
    exists: bool,
    warnings: Vec<String>,
}

impl ConfigPath {
    /// The file to load, whether or not it exists yet.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The discovery tier that chose the file. `None` for `config.kdl`, which is the configuration whichever shell runs and is no
    /// tier of the shell lookup, whether it is there or is the file a first login would create.
    pub fn tier(&self) -> Option<Tier> {
        self.tier
    }

    /// Whether the file is there now.
    ///
    /// A false answer means first login: the session starts from the built-in
    /// configuration and `gnoblinctl config init` can write a copy at this path.
    pub fn exists(&self) -> bool {
        self.exists
    }

    /// What did not stop the lookup but is worth a log line: a launcher file with a key that is not known.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// The path as text, for a log line or a diagnostic.
    pub fn display(&self) -> String {
        self.path.display().to_string()
    }
}

/// Why no configuration file could be named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocateError {
    /// Neither `XDG_CONFIG_HOME` nor `HOME` is usable, so there is no default
    /// location to fall back to.
    NoHome,
    /// Discovery refused: an explicit request that cannot be met, or several equally preferred shells.
    Discovery(DiscoveryError),
}

impl std::fmt::Display for LocateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LocateError::NoHome => {
                formatter.write_str("neither XDG_CONFIG_HOME nor HOME is set, so there is no config path")
            }
            LocateError::Discovery(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for LocateError {}

/// Select the configuration file.
///
/// The only filesystem access in the crate outside the last-good store: the
/// answer says which files are there.
///
/// # Errors
///
/// [`LocateError`] when there is no `config.kdl` and discovery refuses, or when there is no home to build the first-login path
/// from.
pub fn locate(environment: &Environment) -> Result<ConfigPath, LocateError> {
    // A `config.kdl` that is a symlink to nothing is still the configuration: the loader says what is wrong with it, where
    // falling through to a shell would hide it.
    if let Some(file) = environment.config_file()
        && std::fs::symlink_metadata(&file).is_ok()
    {
        return Ok(ConfigPath {
            path: file,
            tier: None,
            exists: true,
            warnings: Vec::new(),
        });
    }
    locate_plugin(environment)
}

/// The file the last accepted document is kept for when there is no `config.kdl`: the shell that discovery selects, or the
/// `config.kdl` a new user creates. A session that has a `config.kdl` uses this to know where its document goes back to when the
/// file is deleted.
///
/// # Errors
///
/// [`LocateError`] when discovery refuses, or when there is no home to build the first-login path from.
pub fn locate_plugin(environment: &Environment) -> Result<ConfigPath, LocateError> {
    match discover(environment, &Request::Discover) {
        Ok(Some(selection)) => Ok(ConfigPath {
            tier: Some(selection.chosen_by),
            path: selection.path,
            exists: true,
            warnings: selection.warnings.iter().map(ToString::to_string).collect(),
        }),
        Ok(None) => Ok(ConfigPath {
            path: environment.config_file().ok_or(LocateError::NoHome)?,
            tier: None,
            exists: false,
            warnings: Vec::new(),
        }),
        Err(error) => Err(LocateError::Discovery(error)),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;

    /// An environment with these homes and data directories that hold nothing, so the host's own `/usr/share` is
    /// not consulted.
    fn environment(home: Option<&str>, config_home: Option<&str>) -> Environment {
        Environment {
            home: home.map(PathBuf::from),
            xdg_config_home: config_home.map(PathBuf::from),
            xdg_data_dirs: Some(OsString::from("/nonexistent/share")),
            ..Environment::default()
        }
    }

    #[test]
    fn a_relative_config_home_is_ignored() {
        let found = locate(&environment(Some("/home/user"), Some("relative/config"))).expect("home fallback");
        assert_eq!(found.path(), Path::new("/home/user/.config/gnoblin/config.kdl"));
        assert_eq!(found.tier(), None);
        assert!(!found.exists());
    }

    #[test]
    fn without_a_home_or_a_config_home_there_is_no_path() {
        assert_eq!(locate(&environment(None, None)), Err(LocateError::NoHome));
    }

    #[test]
    fn a_relative_home_is_not_a_config_location() {
        assert_eq!(locate(&environment(Some("home/user"), None)), Err(LocateError::NoHome));
    }
}
