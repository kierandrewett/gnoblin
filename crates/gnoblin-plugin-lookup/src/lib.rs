//! Where a plugin is loaded from.
//!
//! A pure library: no compositor, no loader, no process state beyond [`Environment::from_env`]. The plugin host asks it for the
//! file of each plugin in the set `config.kdl` makes (`gnoblin_kdl::PluginSet`), and the configuration layer asks it where
//! `config.kdl` is. The first match wins:
//!
//! | Order | Source                                      | Where                                                     |
//! | ----- | ------------------------------------------- | --------------------------------------------------------- |
//! | 1     | [`Source::Path`]                            | The `path` of the plugin's block, `~/` expanded           |
//! | 2     | [`Source::User`]                            | `$XDG_CONFIG_HOME/gnoblin/plugins/`                       |
//! | 3     | [`Source::Installed`]                       | `$XDG_DATA_HOME/gnoblin/plugins/`, then each `$XDG_DATA_DIRS` entry's |
//! | 4     | [`Source::Bundled`]                         | `<core libdir>/gnoblin/plugins/`                          |
//!
//! In a directory, the plugin `window-menu` is `libwindow_menu.so` (as Cargo builds it) or `window-menu.so`: `-` and `_` are
//! one ([`file_names`]). Two of them in one directory are an error that names both. A user or installed plugin with a bundled
//! plugin's name replaces the bundled one, and [`FoundPlugin::replaces`] says which file it replaced.
//!
//! ```no_run
//! use gnoblin_plugin_lookup::{Environment, find};
//!
//! let mut environment = Environment::from_env();
//! environment.core_libdir = Some("/usr/lib64".into()); // where the core library is mapped from
//! match find(&environment, "window-menu", None) {
//!     Ok(found) => println!("{} ({})", found.path.display(), found.source),
//!     Err(error) => eprintln!("gnoblin: {error}"),
//! }
//! ```

mod environment;
mod find;

pub use environment::{CONFIG_FILE_NAME, CONFIG_VARIABLE, Environment, PLUGINS_DIRECTORY};
pub use find::{FoundPlugin, LookupError, Source, file_names, find, find_in, search_dirs};
