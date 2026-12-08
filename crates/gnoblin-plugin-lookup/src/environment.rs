//! The environment a lookup reads, and the XDG rules that turn it into directories.
//!
//! The process environment is captured once into an [`Environment`] and passed in. `set_var` is unsafe in edition
//! 2024 and this workspace forbids unsafe code, so a test supplies an `Environment` instead of changing the test
//! runner's environment, and a caller adds the facts only it knows (where the core library is mapped from).
//!
//! The XDG base directory specification says a relative `XDG_*_HOME` is invalid, so it is ignored rather than
//! resolved against the working directory, where a `sudo` or a desktop file would make it mean something else. A
//! relative entry of `XDG_DATA_DIRS` is ignored for the same reason.

use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

/// The directory Gnoblin owns under every XDG base directory.
const DIRECTORY_NAME: &str = "gnoblin";

/// The file name of the configuration under the config directory.
pub const CONFIG_FILE_NAME: &str = "config.kdl";

/// The directory of plugins under a `gnoblin` config, data or library directory.
pub const PLUGINS_DIRECTORY: &str = "plugins";

/// The directory of the language SDKs' homes beside the core in a build tree (`target/<profile>/sdk/`).
const SDK_BUILD_DIRECTORY: &str = "sdk";

/// The variable that names the configuration file of a session started with `gnoblin --config FILE`. The guardian sets it, to
/// FILE made absolute, in the environment every child of the session inherits, and removes an inherited one when it was started
/// without `--config`; it is how the file reaches the compositor, its plugin host and the services. A relative value is ignored.
pub const CONFIG_VARIABLE: &str = "GNOBLIN_CONFIG";

/// What the XDG specification says `XDG_DATA_DIRS` is when it is unset or empty.
const DEFAULT_DATA_DIRS: &str = "/usr/local/share:/usr/share";

/// The facts a lookup reads, captured so a test can supply them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Environment {
    /// `$HOME`, which the XDG fallbacks and `~/` are built from.
    pub home: Option<PathBuf>,
    /// `$XDG_CONFIG_HOME`, used only when it is an absolute path.
    pub xdg_config_home: Option<PathBuf>,
    /// `$XDG_DATA_HOME`, used only when it is an absolute path.
    pub xdg_data_home: Option<PathBuf>,
    /// `$XDG_DATA_DIRS`, a `:`-separated list; the specification's default when unset or empty.
    pub xdg_data_dirs: Option<OsString>,
    /// The working directory a relative `path` is resolved against.
    pub working_dir: Option<PathBuf>,
    /// The directory the core library is mapped from (`<libdir>`): the bundled plugins are in its `gnoblin/plugins`. Only the code
    /// that knows where the core is can say, so [`Environment::from_env`] leaves it unset.
    pub core_libdir: Option<PathBuf>,
    /// The session's configuration file when it was started with `gnoblin --config FILE` ([`CONFIG_VARIABLE`]), absolute. It takes
    /// the place of `config.kdl` in [`config_dir`](Self::config_dir); the plugin directories stay where they are.
    pub config: Option<PathBuf>,
}

impl Environment {
    /// The process's environment. [`Environment::core_libdir`] is left for the caller.
    pub fn from_env() -> Environment {
        let variable = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        Environment {
            home: variable("HOME").map(PathBuf::from),
            xdg_config_home: variable("XDG_CONFIG_HOME").map(PathBuf::from),
            xdg_data_home: variable("XDG_DATA_HOME").map(PathBuf::from),
            xdg_data_dirs: variable("XDG_DATA_DIRS"),
            working_dir: std::env::current_dir().ok(),
            core_libdir: None,
            config: variable(CONFIG_VARIABLE)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute()),
        }
    }

    /// `$XDG_CONFIG_HOME/gnoblin`, else `$HOME/.config/gnoblin`.
    pub fn config_dir(&self) -> Option<PathBuf> {
        base(&self.xdg_config_home, &self.home, ".config").map(|dir| dir.join(DIRECTORY_NAME))
    }

    /// The configuration file: [`config`](Self::config) when the session names one, else `config.kdl` in
    /// [`config_dir`](Self::config_dir), whether or not it exists.
    pub fn config_file(&self) -> Option<PathBuf> {
        self.config
            .clone()
            .or_else(|| self.config_dir().map(|dir| dir.join(CONFIG_FILE_NAME)))
    }

    /// The user's own plugins: `$XDG_CONFIG_HOME/gnoblin/plugins`.
    pub fn user_dir(&self) -> Option<PathBuf> {
        self.config_dir().map(|dir| dir.join(PLUGINS_DIRECTORY))
    }

    /// Installed plugins, in the order they are searched: `$XDG_DATA_HOME/gnoblin/plugins`, then each absolute `$XDG_DATA_DIRS`
    /// entry's `gnoblin/plugins`, without repeats.
    pub fn installed_dirs(&self) -> Vec<PathBuf> {
        let mut directories: Vec<PathBuf> = base(&self.xdg_data_home, &self.home, ".local/share")
            .map(|dir| dir.join(DIRECTORY_NAME).join(PLUGINS_DIRECTORY))
            .into_iter()
            .collect();
        let list = match &self.xdg_data_dirs {
            Some(list) if !list.is_empty() => list.as_os_str(),
            _ => OsStr::new(DEFAULT_DATA_DIRS),
        };
        for entry in std::env::split_paths(list) {
            if !entry.is_absolute() {
                continue;
            }
            let directory = entry.join(DIRECTORY_NAME).join(PLUGINS_DIRECTORY);
            if !directories.contains(&directory) {
                directories.push(directory);
            }
        }
        directories
    }

    /// The bundled plugins: `<core libdir>/gnoblin/plugins`, when the core's directory is known.
    pub fn bundled_dir(&self) -> Option<PathBuf> {
        self.core_libdir
            .as_ref()
            .map(|dir| dir.join(DIRECTORY_NAME).join(PLUGINS_DIRECTORY))
    }

    /// The home of the language SDK `language` (`python` or `node`), when the core's directory is known and the SDK is there:
    /// `<core libdir>/gnoblin/<language>` in an install (`cargo xtask dist`), else `<core libdir>/sdk/<language>` in a build tree
    /// (`cargo xtask stage`), where Cargo's binary `gnoblin` takes the name of the install's directory.
    pub fn sdk_home(&self, language: &str) -> Option<PathBuf> {
        let libdir = self.core_libdir.as_ref()?;
        [DIRECTORY_NAME, SDK_BUILD_DIRECTORY]
            .into_iter()
            .map(|parent| libdir.join(parent).join(language))
            .find(|home| home.is_dir())
    }

    /// `path` made absolute against the working directory, with `.` components removed. A path that is absolute already, or a
    /// relative one with no working directory known, is returned as it is.
    pub fn absolute(&self, path: &Path) -> PathBuf {
        let joined = match (&self.working_dir, path.is_absolute()) {
            (Some(working_dir), false) => working_dir.join(path),
            _ => path.to_path_buf(),
        };
        clean(&joined)
    }

    /// `text` with a leading `~/` (or a whole `~`) replaced by the home directory. `None` when it starts with `~` and there is no
    /// absolute home.
    pub fn expand_home(&self, text: &str) -> Option<PathBuf> {
        let home = || self.home.as_ref().filter(|home| home.is_absolute());
        if text == "~" {
            return home().cloned();
        }
        match text.strip_prefix("~/") {
            Some(rest) => home().map(|home| home.join(rest)),
            None => Some(PathBuf::from(text)),
        }
    }
}

/// An absolute `xdg`, else `home` joined with `fallback`; nothing when neither is absolute.
fn base(xdg: &Option<PathBuf>, home: &Option<PathBuf>, fallback: &str) -> Option<PathBuf> {
    if let Some(xdg) = xdg.as_ref().filter(|xdg| xdg.is_absolute()) {
        return Some(xdg.clone());
    }
    home.as_ref()
        .filter(|home| home.is_absolute())
        .map(|home| home.join(fallback))
}

/// `path` without `.` components.
fn clean(path: &Path) -> PathBuf {
    path.components()
        .filter(|component| !matches!(component, Component::CurDir))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment() -> Environment {
        Environment {
            home: Some(PathBuf::from("/home/k")),
            xdg_data_dirs: Some(OsString::from("/usr/share:relative/share:/usr/share:/opt/share")),
            ..Environment::default()
        }
    }

    #[test]
    fn the_config_dir_falls_back_to_dot_config_and_a_relative_config_home_is_ignored() {
        assert_eq!(
            environment().config_dir(),
            Some(PathBuf::from("/home/k/.config/gnoblin"))
        );
        let relative = Environment {
            xdg_config_home: Some(PathBuf::from("relative/cfg")),
            ..environment()
        };
        assert_eq!(relative.config_dir(), Some(PathBuf::from("/home/k/.config/gnoblin")));
        let absolute = Environment {
            xdg_config_home: Some(PathBuf::from("/cfg")),
            ..environment()
        };
        assert_eq!(absolute.user_dir(), Some(PathBuf::from("/cfg/gnoblin/plugins")));
    }

    #[test]
    fn a_session_config_file_takes_the_place_of_config_kdl_and_leaves_the_plugin_directories() {
        assert_eq!(
            environment().config_file(),
            Some(PathBuf::from("/home/k/.config/gnoblin/config.kdl"))
        );
        let named = Environment {
            config: Some(PathBuf::from("/dev/project/dev.kdl")),
            ..environment()
        };
        assert_eq!(named.config_file(), Some(PathBuf::from("/dev/project/dev.kdl")));
        assert_eq!(named.user_dir(), Some(PathBuf::from("/home/k/.config/gnoblin/plugins")));
        let without_home = Environment {
            config: Some(PathBuf::from("/dev/project/dev.kdl")),
            ..Environment::default()
        };
        assert_eq!(
            without_home.config_file(),
            Some(PathBuf::from("/dev/project/dev.kdl")),
            "a named file needs no config directory"
        );
    }

    #[test]
    fn installed_plugins_are_the_data_home_then_each_absolute_data_dir_once() {
        assert_eq!(
            environment().installed_dirs(),
            vec![
                PathBuf::from("/home/k/.local/share/gnoblin/plugins"),
                PathBuf::from("/usr/share/gnoblin/plugins"),
                PathBuf::from("/opt/share/gnoblin/plugins"),
            ]
        );
    }

    #[test]
    fn the_bundled_directory_is_under_the_cores_directory_when_it_is_known() {
        assert_eq!(environment().bundled_dir(), None);
        let known = Environment {
            core_libdir: Some(PathBuf::from("/usr/lib64")),
            ..environment()
        };
        assert_eq!(known.bundled_dir(), Some(PathBuf::from("/usr/lib64/gnoblin/plugins")));
    }

    #[test]
    fn a_tilde_is_the_home_and_without_a_home_it_is_nothing() {
        assert_eq!(
            environment().expand_home("~/dev/x.so"),
            Some(PathBuf::from("/home/k/dev/x.so"))
        );
        assert_eq!(environment().expand_home("/x.so"), Some(PathBuf::from("/x.so")));
        assert_eq!(Environment::default().expand_home("~/x.so"), None);
    }
}
