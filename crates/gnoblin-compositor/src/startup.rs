//! The document a session starts from: the configuration, read once when the session starts, and the settings only a start
//! reads applied from it.
//!
//! A session takes its start-up settings (the cursor, the session tables, the monitors, the X11 session, the renderer and
//! the backend) from one document. When the configuration `gnoblin_config::locate` names is a `config.kdl`, the document is
//! that file read with its includes ([`ConfigSource`]), and the session keeps the source so that it can apply the document
//! live, watch the files and reload them. Otherwise it is the last accepted document the last-good store keeps for the
//! configuration the session runs.
//! [`StartupDocument::from_environment`] finds the store and the configuration path and reads the document once, so
//! every section comes from the same version of the file. [`StartupDocument::apply`] then gives each section to its
//! module's applier, a pure function of the document. A test configures a session from a [`Config`] value with
//! [`StartupDocument::from_config`], and needs no state directory.
//!
//! The same [`DocumentHome`] is where the running session saves each document it accepts, so a document is kept for the
//! configuration the session started from.
//!
//! # Failure modes first
//!
//! 1. **No state directory, or no configuration path.** Nothing is kept, so the session starts from the defaults and
//!    keeps nothing it accepts. Said at debug, with the reason.
//! 2. **No stored document, or one kept for another configuration.** A first login, or a session that changed plugin: the
//!    defaults, said at debug.
//! 3. **A stored document that cannot be read** (not private to this user, torn, refused by this version's schema). The
//!    defaults, with a warning that names the error, the store's file, the configuration path and the settings that use
//!    their defaults: `an_unreadable_document_starts_from_the_defaults_and_keeps_its_home`.
//! 4. **A `config.kdl` section that does not validate.** The section is dropped and the rest is used, with a warning that
//!    names each problem and where it was written: `a_config_kdl_section_with_a_problem_is_dropped_and_the_rest_is_used`.
//! 5. **A `config.kdl` that cannot be read at all** (a syntax error, a missing include). The last accepted document the
//!    store keeps for it, else the defaults, with a warning that names each error; the files are still watched, so repairing
//!    the file applies it: `a_config_kdl_that_cannot_be_read_starts_from_the_last_accepted_document`.
//! 6. **A plugin settings layer that cannot be read** (not private to this user, torn, refused by this version's schema),
//!    or that does not validate with the file's sections over it. `config.kdl` alone, with a warning that names the error.
//!
//! In every case the backend is still decided: the `GNOBLIN_BACKEND` override and the host apply with the defaults, and a
//! refusal of them ends the start.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use gnoblin_config::{Config, Environment, Store, StoreError};

use crate::config_source::{ConfigSource, layer};

use crate::backend_select::{self, BackendSettings, HostView, SelectError};
use crate::{SessionConfig, cursor, monitors, renderer, session_tables, xwayland};

use crate::log;

/// The settings a start reads from the document, named in the log lines that say they use their defaults.
const SECTIONS: &str = "cursor, session tables, monitors, xwayland, renderer, backend";

/// Where the session's accepted document is kept: the last-good store, and the configuration path the document is filed
/// under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentHome {
    store: Store,
    source: PathBuf,
}

impl DocumentHome {
    /// The document `store` keeps for the configuration at `source`.
    #[must_use]
    pub fn new(store: Store, source: PathBuf) -> Self {
        Self { store, source }
    }

    /// The store and configuration path of this process, or [`None`] when it has no state directory or no configuration
    /// path, which is said at debug.
    fn from_environment() -> Option<Self> {
        let Some(store) = Store::from_env() else {
            log::debug!(
                area = "startup",
                sections = SECTIONS,
                "no state directory is set; the defaults are used"
            );
            return None;
        };
        match gnoblin_config::locate(&Environment::from_env()) {
            Ok(located) => Some(Self::new(store, located.path().to_path_buf())),
            Err(error) => {
                log::debug!(area = "startup", %error, sections = SECTIONS, "no configuration file; the defaults are used");
                None
            }
        }
    }

    /// The same store, filing the document under `source`: a session that gains or loses its `config.kdl` changes the file its
    /// document is kept for.
    pub(crate) fn rekeyed(&self, source: PathBuf) -> Self {
        Self {
            store: self.store.clone(),
            source,
        }
    }

    /// The configuration path the document is filed under.
    #[must_use]
    pub fn source(&self) -> &Path {
        &self.source
    }

    /// Keeps `config` as the last accepted document of this configuration.
    pub(crate) fn save(&self, config: &Config) -> Result<(), StoreError> {
        self.store.save(&self.source, config)
    }

    /// The plugin settings layer kept for this configuration ([`Store::plugin_settings`]): what the plugins wrote under the
    /// sections `config.kdl` did not name. [`None`] when none is kept, or one is kept for another configuration (said at
    /// debug), and when it cannot be read (said with a warning that names the error, the store's file and the configuration
    /// path).
    pub(crate) fn plugin_settings(&self) -> Option<Config> {
        let store = self.store.plugin_settings();
        match store.load(&self.source) {
            Ok(stored) => Some(stored.config),
            Err(error) if error.is_absent() || error.is_other_source() => {
                log::debug!(area = "startup", %error, "no plugin settings are kept for this configuration");
                None
            }
            Err(error) => {
                log::warn!(
                    area = "startup",
                    %error,
                    store = %store.path().display(),
                    source = %self.source.display(),
                    "the plugin settings that were kept cannot be read; config.kdl is laid over none"
                );
                None
            }
        }
    }

    /// Keeps `layer` as the plugin settings layer of this configuration.
    pub(crate) fn save_plugin_settings(&self, layer: &Config) -> Result<(), StoreError> {
        self.store.plugin_settings().save(&self.source, layer)
    }
}

/// The accepted document a session starts from, read once, and where it is kept.
#[derive(Debug, Default)]
pub struct StartupDocument {
    home: Option<DocumentHome>,
    config: Option<Config>,
    source: Option<ConfigSource>,
}

impl StartupDocument {
    /// The document this process's configuration is: the `config.kdl` it locates, or else the last accepted document this
    /// process's state directory keeps for the configuration it locates. The defaults when there is none, or when it cannot be
    /// read (see the module's failure modes).
    ///
    /// The session reads and watches `$XDG_CONFIG_HOME/gnoblin/config.kdl` whether or not the file exists yet.
    #[must_use]
    pub fn from_environment() -> Self {
        let environment = Environment::from_env();
        let Some(path) = environment.config_file() else {
            return DocumentHome::from_environment().map_or_else(Self::default, Self::load);
        };
        // With no state directory nothing is kept, but the file is still read and watched.
        let Some(store) = Store::from_env() else {
            return Self::from_config_file(ConfigSource::new(path, gnoblin_kdl::Options::default()), None);
        };
        // The document is kept under `config.kdl`'s path, whether or not the file exists yet: no plugin has a document of its own.
        let home = DocumentHome::new(store.clone(), path.clone());
        let source = ConfigSource::new(path, gnoblin_kdl::Options::default())
            .with_plugin_settings_home(Some(home.clone()))
            .with_store(Some(store));
        Self::from_config_file(source, Some(home))
    }

    /// The document `source`'s `config.kdl` says, kept in `home` when there is one.
    ///
    /// A section that does not validate is dropped and the rest is used. A file that cannot be read at all starts from what
    /// `home` keeps, else the defaults. The files are watched either way.
    ///
    /// A `config.kdl` that is not there yet is not an error: the session starts from what `home` keeps (the plugin settings
    /// layer), and watches the directory the file will appear in. When it does, it is read and applied live.
    ///
    /// A file that reads is laid over the plugin settings layer `home` keeps beside the last accepted document
    /// ([`DocumentHome::plugin_settings`]): a section the file names is the file's whole, and one it leaves out is what the
    /// plugins wrote last.
    #[must_use]
    pub fn from_config_file(mut source: ConfigSource, home: Option<DocumentHome>) -> Self {
        if !source.exists() {
            let (_, watch) = source.read(None);
            source.record(watch, None);
            let source = source.with_plugin_settings_home(home.clone());
            return Self {
                source: Some(source),
                ..home.map_or_else(Self::default, Self::load)
            };
        }
        let (read, watch) = source.read(None);
        match read {
            Ok(reading) => {
                for note in &reading.notes {
                    log::warn!(area = "startup", path = %source.path().display(), note = %note, "configuration note");
                }
                source.record(watch, Some(&reading.config));
                // What the plugins wrote in earlier sessions lies under the file, as a commit of this session does.
                let plugin_settings = home.as_ref().and_then(DocumentHome::plugin_settings);
                let config = match &plugin_settings {
                    None => reading.config,
                    Some(settings) => match layer(Some(settings.document()), Some(reading.config.document())) {
                        Ok(layered) => layered,
                        Err(report) => {
                            log::warn!(
                                area = "startup",
                                path = %source.path().display(),
                                %report,
                                "the plugin settings that were kept do not validate under config.kdl; config.kdl is used alone"
                            );
                            reading.config
                        }
                    },
                };
                let source = source.with_plugin_settings(plugin_settings.map(|settings| settings.document().clone()));
                Self {
                    home,
                    config: Some(config),
                    source: Some(source),
                }
            }
            Err(message) => {
                log::warn!(
                    area = "startup",
                    path = %source.path().display(),
                    %message,
                    "the configuration cannot be used; the last accepted document is used, else the defaults"
                );
                let fallback = home.map_or_else(Self::default, Self::load);
                // A file that was never read has no last good document of its own: the session runs on the plugin settings layer
                // until the file is repaired. It starts from that layer's last good document and files what the plugin host
                // commits under its home; with no home it starts from the defaults and files nothing, so a commit is never kept
                // under `config.kdl`, where the next start would take it for the file's.
                if fallback.config.is_none() {
                    source.record(watch, None);
                    let settings = source.plugin_settings_home().cloned();
                    return Self {
                        source: Some(source),
                        ..settings.map_or_else(Self::default, Self::load)
                    };
                }
                // The document the file last came to stands for the file until it is repaired, so a plugin settings commit made in
                // the meantime is laid under it rather than replacing it (and the file's last-good with it).
                source.record(watch, fallback.config.as_ref());
                Self {
                    source: Some(source),
                    ..fallback
                }
            }
        }
    }

    /// Reads the document `home` keeps. An absent document, or one kept for another configuration, is the defaults; one
    /// that cannot be read is the defaults with a warning naming the store's file and the configuration path. The home is
    /// kept either way, so the session saves what it commits there.
    #[must_use]
    pub fn load(home: DocumentHome) -> Self {
        let config = match home.store.load(&home.source) {
            Ok(stored) => Some(stored.config),
            Err(error) if error.is_absent() || error.is_other_source() => {
                log::debug!(area = "startup", %error, sections = SECTIONS, "no configuration file; the defaults are used");
                None
            }
            Err(error) => {
                log::warn!(
                    area = "startup",
                    %error,
                    store = %home.store.path().display(),
                    source = %home.source.display(),
                    sections = SECTIONS,
                    "configuration not readable; the defaults are used"
                );
                None
            }
        };
        Self {
            home: Some(home),
            config,
            source: None,
        }
    }

    /// A session that starts from `config` and keeps nothing it commits.
    #[must_use]
    pub fn from_config(config: Config) -> Self {
        Self {
            home: None,
            config: Some(config),
            source: None,
        }
    }

    /// The accepted document, or [`None`] for the defaults.
    #[must_use]
    pub fn config(&self) -> Option<&Config> {
        self.config.as_ref()
    }

    /// Where the document is kept, or [`None`] when nothing is.
    #[must_use]
    pub fn home(&self) -> Option<&DocumentHome> {
        self.home.as_ref()
    }

    /// Sets every start-up setting of `session` from the document, then decides the backend from it, the
    /// `GNOBLIN_BACKEND` override and the host. The X11 binary is looked for on `PATH`. The document becomes
    /// [`SessionConfig::started_with`] and its home [`SessionConfig::last_good`].
    ///
    /// # Errors
    ///
    /// [`SelectError`] for an override no backend has, and for `nested` with no reachable host.
    pub fn apply(self, session: &mut SessionConfig) -> Result<(), SelectError> {
        let requested = std::env::var(backend_select::ENV).ok();
        let path = std::env::var_os("PATH");
        self.apply_with(
            session,
            requested.as_deref(),
            &HostView::from_process(),
            path.as_deref(),
        )
    }

    /// [`apply`](Self::apply) with the override, the host and the X11 search path given, instead of read from the process. A test
    /// that starts a session from a document names the backend it wants here.
    ///
    /// # Errors
    ///
    /// [`SelectError`] for an override no backend has, and for `nested` with no reachable host.
    pub fn apply_with(
        self,
        session: &mut SessionConfig,
        requested: Option<&str>,
        host: &HostView,
        path: Option<&OsStr>,
    ) -> Result<(), SelectError> {
        let Self { home, config, source } = self;
        if let Some(document) = &config {
            cursor::apply(session, document);
            session_tables::apply(session, document);
            monitors::apply(session, document);
        }
        xwayland::apply(
            session,
            config.as_ref().and_then(|document| document.xwayland.as_ref()),
            path,
        );
        if let Some(document) = &config {
            renderer::apply(session, document);
        }
        let backend = config
            .as_ref()
            .and_then(|document| document.compositor.as_ref())
            .map(BackendSettings::from_section)
            .unwrap_or_default();
        session.started_with = config;
        session.last_good = home;
        session.config_source = source;
        backend_select::apply(session, &backend, requested, host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Backend;

    /// A document with a cursor, a workspace, a renderer and a monitor scale.
    fn document() -> Config {
        Config::from_json_bytes(
            br#"{"cursor":{"theme":"Adwaita","size":32},"workspaces":[{"id":"web","name":"Web"}],
                 "compositor":{"renderer":"software","user-shaders":false},"monitors":{"global-scale":2}}"#,
        )
        .expect("the document is valid")
    }

    #[test]
    fn every_start_up_setting_comes_from_the_one_document() {
        let mut session = SessionConfig::default();
        StartupDocument::from_config(document())
            .apply_with(&mut session, Some("headless"), &HostView::default(), None)
            .expect("headless is chosen");
        assert_eq!(session.wayland.cursor.theme, "Adwaita");
        assert_eq!(session.wayland.cursor.size, 32);
        assert_eq!(session.wayland.workspace_names, vec!["web:Web".to_owned()]);
        assert_eq!(session.wayland.monitors.global_scale, Some(2));
        assert_eq!(session.renderer, Some(gnoblin_config::RendererChoice::Software));
        assert!(!session.wayland.user_shaders);
        assert_eq!(session.backend, Backend::Headless);
        assert_eq!(session.started_with.as_ref(), Some(&document()));
        assert_eq!(session.last_good, None, "a document given as a value is kept nowhere");
    }

    #[test]
    fn no_document_keeps_every_default_and_still_decides_the_backend() {
        let mut session = SessionConfig::default();
        let defaults = SessionConfig::default();
        StartupDocument::default()
            .apply_with(&mut session, Some("headless"), &HostView::default(), None)
            .expect("headless is chosen");
        assert_eq!(session.wayland.cursor, defaults.wayland.cursor);
        assert_eq!(session.wayland.user_shaders, defaults.wayland.user_shaders);
        assert_eq!(session.renderer, None);
        assert_eq!(session.started_with, None);
        assert_eq!(session.backend, Backend::Headless);
        let refused = StartupDocument::default().apply_with(&mut session, Some("x11"), &HostView::default(), None);
        assert!(matches!(refused, Err(SelectError::UnknownValue { .. })), "{refused:?}");
    }

    #[test]
    fn a_kept_document_is_read_back_from_its_home() {
        let state = tempfile::tempdir().expect("a temporary directory");
        let home = DocumentHome::new(Store::new(state.path()), state.path().join("plugin.so"));
        home.save(&document()).expect("the document is kept");
        let loaded = StartupDocument::load(home.clone());
        assert_eq!(loaded.config(), Some(&document()));
        assert_eq!(loaded.home(), Some(&home));
        let other = DocumentHome::new(Store::new(state.path()), state.path().join("other.ts"));
        assert_eq!(
            StartupDocument::load(other).config(),
            None,
            "a document kept for another configuration is not this one's"
        );
    }

    #[test]
    fn an_unreadable_document_starts_from_the_defaults_and_keeps_its_home() {
        let state = tempfile::tempdir().expect("a temporary directory");
        let store = Store::new(state.path());
        let home = DocumentHome::new(store.clone(), state.path().join("plugin.so"));
        home.save(&document()).expect("the document is kept");
        std::fs::write(store.path(), b"torn").expect("the kept file is overwritten");
        let loaded = StartupDocument::load(home.clone());
        assert_eq!(loaded.config(), None);
        assert_eq!(
            loaded.home(),
            Some(&home),
            "the next commit still has somewhere to be kept"
        );
    }
}

#[cfg(test)]
mod fallback_tests {
    use super::*;

    #[test]
    fn a_broken_config_file_falls_back_to_its_last_good_and_that_is_what_the_file_stands_for() {
        let state = tempfile::tempdir().expect("a temporary directory");
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("config.kdl");
        std::fs::write(&path, "input {\n").expect("a broken file");
        let home = DocumentHome::new(Store::new(state.path()), path.clone());
        let kept = Config::from_json_bytes(br#"{"cursor":{"size":48}}"#).expect("valid");
        home.save(&kept).expect("kept");
        let source = ConfigSource::new(path, gnoblin_kdl::Options::default());
        let startup = StartupDocument::from_config_file(source, Some(home));
        assert_eq!(startup.config(), Some(&kept));
        let source = startup.source.expect("the file is still watched");
        assert_eq!(
            source.accepted(),
            Some(kept.document()),
            "a plugin commit must be laid under the last good document, not replace it"
        );
    }
}
