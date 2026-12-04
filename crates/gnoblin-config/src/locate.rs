//! The one place that decides which file is the configuration: the file the session was started with (`gnoblin --config FILE`,
//! which reaches every process of the session as [`CONFIG_VARIABLE`]), else `$XDG_CONFIG_HOME/gnoblin/config.kdl`.
//!
//! The answer does not depend on which plugins run. A `config.kdl` that cannot be read is still the answer: the loader says
//! what is wrong with it. One that is not there yet is the file a new user creates, and [`ConfigPath::exists`] is false: the
//! session starts from the built-in configuration. The last-good store keeps the last accepted document under this path.
//!
//! The environment is passed in rather than read from the process: `set_var` is unsafe in edition 2024 and this
//! workspace forbids unsafe, so a test supplies an [`Environment`] instead of mutating the test runner's environment.

use std::path::{Path, PathBuf};

/// The environment a lookup reads, and the variable that names a session's own configuration file.
pub use gnoblin_plugin_lookup::{CONFIG_VARIABLE, Environment};

/// The selected configuration file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigPath {
    path: PathBuf,
    exists: bool,
}

impl ConfigPath {
    /// The file to load, whether or not it exists yet.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the file is there now.
    ///
    /// A false answer means first login: the session starts from the built-in
    /// configuration and `gnoblinctl config init` can write a copy at this path.
    pub fn exists(&self) -> bool {
        self.exists
    }

    /// The path as text, for a log line or a diagnostic.
    pub fn display(&self) -> String {
        self.path.display().to_string()
    }
}

/// Why no configuration file could be named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocateError {
    /// Neither `XDG_CONFIG_HOME` nor `HOME` is usable, so there is no location for `config.kdl`.
    NoHome,
}

impl std::fmt::Display for LocateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LocateError::NoHome => {
                formatter.write_str("neither XDG_CONFIG_HOME nor HOME is set, so there is no config path")
            }
        }
    }
}

impl std::error::Error for LocateError {}

/// Selects the configuration file: `config.kdl` in the config directory, there or not. A `config.kdl` that is a symlink to
/// nothing is there: the loader says what is wrong with it.
///
/// # Errors
///
/// [`LocateError::NoHome`] when there is no config directory to name the file in.
pub fn locate(environment: &Environment) -> Result<ConfigPath, LocateError> {
    let path = environment.config_file().ok_or(LocateError::NoHome)?;
    let exists = std::fs::symlink_metadata(&path).is_ok();
    Ok(ConfigPath { path, exists })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment(home: Option<&str>, config_home: Option<&str>) -> Environment {
        Environment {
            home: home.map(PathBuf::from),
            xdg_config_home: config_home.map(PathBuf::from),
            ..Environment::default()
        }
    }

    #[test]
    fn a_relative_config_home_is_ignored() {
        let found = locate(&environment(Some("/home/user"), Some("relative/config"))).expect("home fallback");
        assert_eq!(found.path(), Path::new("/home/user/.config/gnoblin/config.kdl"));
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
