//! The one place that decides which file is the configuration.
//!
//! 1. `$XDG_CONFIG_HOME/gnoblin/config.kdl`, when it exists. It is the configuration, and the file the last accepted document is
//!    kept for (the last-good store is keyed by its path). It has no [`ConfigPath::language`]: no script is evaluated for it. The
//!    answer does not depend on which shell runs, and a `config.kdl` that cannot be read is still the answer: the loader says
//!    what is wrong with it.
//! 2. Without one, the shell that discovery selects (`gnoblin-shell-discovery`, which owns the tiers and the error text). The
//!    runtime of a TypeScript or JavaScript shell commits the document its script builds, and the core commits what a Python or a
//!    native shell wrote to the settings; the file the document is kept for is that shell. A selected shell in another
//!    language (Python, a native module) has no script this runtime evaluates, so its [`ConfigPath::language`] is none.
//! 3. When discovery finds no shell at all (a first login before the packaged default is installed), the answer is the file a
//!    new user is told to create, `$XDG_CONFIG_HOME/gnoblin/shell.ts`, and [`ConfigPath::exists`] is false: the session starts
//!    from the built-in configuration and `gnoblinctl config init` can write a copy there.
//!
//! The environment is passed in rather than read from the process: `set_var` is unsafe in edition 2024 and this
//! workspace forbids unsafe, so a test supplies an [`Environment`] instead of mutating the test runner's environment.
//!
//! This is also the only module that looks at the filesystem before a document exists: the answer includes whether
//! the file is there, which is what tells the session to start from the built-in configuration on first login.

use std::path::{Path, PathBuf};

use gnoblin_shell_discovery::{DiscoveryError, Language as ShellLanguage, Request, discover};
/// The environment a lookup reads, and the tier of the lookup that chose the file.
pub use gnoblin_shell_discovery::{Environment, Tier};

/// The file a new user is told to create.
const NEW_FILE_EXTENSION: &str = "ts";

/// The language a configuration file is written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    /// `shell.ts`: TypeScript.
    TypeScript,
    /// `shell.js`: JavaScript.
    JavaScript,
}

impl Language {
    /// The name a log line uses.
    pub fn as_str(self) -> &'static str {
        match self {
            Language::TypeScript => "typescript",
            Language::JavaScript => "javascript",
        }
    }
}

/// The selected configuration file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigPath {
    path: PathBuf,
    tier: Option<Tier>,
    exists: bool,
    language: Option<Language>,
    warnings: Vec<String>,
}

impl ConfigPath {
    /// The file to load, whether or not it exists yet.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The discovery tier that chose the file; for a first login it is [`Tier::UserConfig`], the tier the new file
    /// would be found in. `None` for `config.kdl`, which is the configuration whichever shell runs and is no tier of the
    /// shell lookup.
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

    /// The language of the file, from its extension: none for a shell this runtime does not evaluate (a Python shell, a native module),
    /// which is the file the last accepted document is kept for and nothing more. For a file that is not there it is the language of the
    /// name that would be created.
    pub fn language(&self) -> Option<Language> {
        self.language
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
            language: None,
            warnings: Vec::new(),
        });
    }
    locate_shell(environment)
}

/// The file the last accepted document is kept for when there is no `config.kdl`: the shell that discovery selects, or the file a
/// new user is told to create. A session that has a `config.kdl` uses this to know where its document goes back to when the file
/// is deleted.
///
/// # Errors
///
/// [`LocateError`] when discovery refuses, or when there is no home to build the first-login path from.
pub fn locate_shell(environment: &Environment) -> Result<ConfigPath, LocateError> {
    match discover(environment, &Request::Discover) {
        Ok(selection) => {
            let language = match &selection.language {
                ShellLanguage::TypeScript => Some(Language::TypeScript),
                ShellLanguage::JavaScript => Some(Language::JavaScript),
                _ => None,
            };
            Ok(ConfigPath {
                tier: Some(selection.chosen_by),
                path: selection.path,
                exists: true,
                language,
                warnings: selection.warnings.iter().map(ToString::to_string).collect(),
            })
        }
        Err(DiscoveryError::NoShell { .. }) => {
            let path = environment
                .user_shell_file(NEW_FILE_EXTENSION)
                .ok_or(LocateError::NoHome)?;
            Ok(ConfigPath {
                path,
                tier: Some(Tier::UserConfig),
                exists: false,
                language: Some(Language::TypeScript),
                warnings: Vec::new(),
            })
        }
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
        assert_eq!(found.path(), Path::new("/home/user/.config/gnoblin/shell.ts"));
        assert_eq!(found.tier(), Some(Tier::UserConfig));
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
