//! The X11 session, from the `xwayland` configuration section.
//!
//! X11 starts when an `Xwayland` binary is on `PATH`. A document with no `xwayland` table
//! starts it with the documented defaults. A host with no binary runs a working session
//! without X11: that is logged once and no server is started. A value the section states
//! that cannot be run is refused by naming its leaf, and the session starts without X11
//! rather than with a different policy from the one written.

use std::ffi::{OsStr, OsString};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gnoblin_backend::x11::{Restart, Start};
use gnoblin_client::{Reporter, report};
use gnoblin_config::{Config, Xwayland};

use gnoblin_wayland::{ControlHandle, XwaylandSession};
use gnoblin_xwayland::xsettings::{Setting, XSettings};
use gnoblin_xwayland::{Handle, Settings, Xwayland as Supervisor, probe};

use crate::SessionConfig;

use crate::log;

/// Sets `config.xwayland` to what the `xwayland` section of the accepted document the session starts from states, or to
/// the documented defaults when there is no document or no section, looking for the binary on `path`.
pub(crate) fn apply(config: &mut SessionConfig, section: Option<&Xwayland>, path: Option<&OsStr>) {
    match settings_for(section, path) {
        Ok(Some(settings)) => config.xwayland = Some(settings),
        Ok(None) => {
            log::info!(
                area = "xwayland",
                "no Xwayland binary on PATH; the session runs without X11"
            );
            config.xwayland = None;
        }
        Err(reason) => {
            log::warn!(area = "xwayland", "{reason}; the session runs without X11");
            config.xwayland = None;
        }
    }
}

/// The settings `section` states, or [`None`] when there is no binary on `path`.
///
/// # Errors
///
/// The leaf and the reason, when a value cannot be run. The schema already checked the
/// type and the list members; the scale is re-checked here because a value between zero
/// and `0.5` passes the schema and would round to a scale of zero.
fn settings_for(section: Option<&Xwayland>, path: Option<&OsStr>) -> Result<Option<Settings>, String> {
    if let Some(factor) = section.and_then(|section| section.scaling_factor) {
        Settings::scale_from_factor(factor).map_err(|error| format!("xwayland.scaling-factor: {error}"))?;
    }
    if probe(path).is_err() {
        return Ok(None);
    }
    Ok(Some(section.map_or_else(Settings::default, Settings::from_config)))
}

/// Builds the X11 session for the settings it is given, or none when they are [`None`].
///
/// The session is built on the thread that commits the configuration and then handed to the
/// compositor loop, which starts the server. A session is built per start, so a restart gets a
/// fresh supervisor and window policy.
pub(crate) type Factory = Box<dyn FnMut(Option<Settings>) -> Option<XwaylandSession> + Send>;

/// What the guardian was last told about X11, shared by the reconciler, which reports each accepted revision, and the running
/// session, which reports a server that failed.
#[derive(Debug, Default)]
pub(crate) struct X11Status {
    /// The last revision reported, [`None`] before the first.
    revision: Option<u64>,
    /// The running session's server failed and no server has been ready since: no display is coming until one is.
    failed: bool,
}

/// The factory for `path`, publishing `xsettings` to every server the session starts.
///
/// Every server reports its display to `reporter` once it is ready, so the guardian can give
/// the children it starts afterwards `DISPLAY`, and reports X11 off when it fails, so the
/// children held for a display start at once.
pub(crate) fn factory(
    path: Option<OsString>,
    xsettings: Option<Box<dyn XSettings>>,
    reporter: Arc<Mutex<Reporter>>,
    status: Arc<Mutex<X11Status>>,
) -> Factory {
    // One owner serves every server the session starts: a restart publishes the owner's values
    // to the new server, and the owner keeps the record of what was published.
    let owner = xsettings.map(|owner| Arc::new(Mutex::new(owner)));
    Box::new(move |settings| {
        let settings = settings?;
        let owner: Option<Box<dyn XSettings>> = owner
            .as_ref()
            .map(|owner| Box::new(SharedOwner(Arc::clone(owner))) as Box<dyn XSettings>);
        let (handle, windows) = Supervisor::with_settings(settings, path.clone(), owner).parts();
        let session = ReportingSession {
            inner: handle,
            reporter: Arc::clone(&reporter),
            status: Arc::clone(&status),
        };
        Some(XwaylandSession::new(Box::new(session), Box::new(windows)))
    })
}

/// The X11 session policy, plus the reports to the guardian that the server is ready or failed.
///
/// The guardian's ready report is sent before any loop starts, and the display number is only
/// known once the server answers ready, so the number follows in its own report.
struct ReportingSession {
    inner: Handle,
    reporter: Arc<Mutex<Reporter>>,
    status: Arc<Mutex<X11Status>>,
}

impl gnoblin_backend::x11::Session for ReportingSession {
    fn start(&mut self, now: Instant) -> Start {
        self.inner.start(now)
    }

    fn ready(&mut self, display: u32, now: Instant) {
        self.inner.ready(display, now);
        self.status.lock().unwrap_or_else(PoisonError::into_inner).failed = false;
        let environment = [("DISPLAY".to_owned(), format!(":{display}"))];
        // A program the session starts from now on reaches this server, as the guardian's children do.
        gnoblin_client::children::publish(&environment);
        self.reporter
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .display(&environment);
    }

    fn failed(&mut self, now: Instant) -> Restart {
        // The server is gone, and a program started now must not be pointed at its display: a restart publishes the next.
        gnoblin_client::children::withdraw("DISPLAY");
        // Nor should a program held for the display wait for one: X11 is off for the revision in force until a server is ready.
        // The status stays locked until the line is written, so the guardian never reads an earlier revision after a later one.
        let mut status = self.status.lock().unwrap_or_else(PoisonError::into_inner);
        status.failed = true;
        if let Some(revision) = status.revision {
            self.reporter
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .write(&report::x11(revision, false));
        }
        drop(status);
        self.inner.failed(now)
    }

    fn startup_deadline(&self) -> Duration {
        self.inner.startup_deadline()
    }

    fn settings(&mut self) -> Vec<(String, Setting)> {
        self.inner.settings()
    }

    fn settings_published(&mut self, result: Result<(), String>) {
        self.inner.settings_published(result);
    }
}

/// An XSETTINGS owner the session shares across the servers it starts.
#[derive(Debug)]
struct SharedOwner(Arc<Mutex<Box<dyn XSettings>>>);

impl SharedOwner {
    fn with<T>(&self, use_owner: impl FnOnce(&mut dyn XSettings) -> T) -> T {
        let mut owner = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        use_owner(owner.as_mut())
    }
}

impl XSettings for SharedOwner {
    fn settings(&mut self) -> Vec<(String, Setting)> {
        self.with(|owner| owner.settings())
    }

    fn published(&mut self, result: Result<(), String>) {
        self.with(|owner| owner.published(result));
    }
}

/// The X11 session the accepted configuration asks for, and the one the loop is running.
///
/// The compositor loop owns the server; this keeps what was last sent to it, so a commit that
/// leaves the X11 settings unchanged leaves the running server alone.
pub(crate) struct XwaylandReconciler {
    /// The settings of the session the loop was last given, [`None`] for no X11.
    applied: Option<Settings>,
    /// The search path the binary is looked for on, read once at startup.
    path: Option<OsString>,
    /// Builds the session for a set of settings.
    factory: Factory,
    /// Reports the X11 state to the guardian for each accepted revision.
    reporter: Arc<Mutex<Reporter>>,
    /// The revision last reported and whether the running server failed, shared with the session the factory built.
    status: Arc<Mutex<X11Status>>,
}

impl XwaylandReconciler {
    /// A reconciler whose loop was started with `applied`, built by `factory`, which shares `status`.
    pub(crate) fn new(
        applied: Option<Settings>,
        path: Option<OsString>,
        factory: Factory,
        reporter: Arc<Mutex<Reporter>>,
        status: Arc<Mutex<X11Status>>,
    ) -> Self {
        Self {
            applied,
            path,
            factory,
            reporter,
            status,
        }
    }

    /// The X11 settings `config` asks for: [`None`] when no binary is on the search path.
    ///
    /// # Errors
    ///
    /// The leaf and the reason, when a value cannot be run (see [`settings_for`]).
    pub(crate) fn desired(&self, config: &Config) -> Result<Option<Settings>, String> {
        settings_for(config.xwayland.as_ref(), self.path.as_deref())
    }

    /// Makes the loop run `desired` for configuration `revision`: a changed set starts a new
    /// session, and `None` stops the running one. Unchanged settings do nothing. The X11 state
    /// is reported either way, so an application waiting for `DISPLAY` knows whether to keep
    /// waiting for this revision.
    ///
    /// # Errors
    ///
    /// The reason the loop refused the change, which leaves the running session as it was.
    pub(crate) fn apply(
        &mut self,
        control: &ControlHandle,
        revision: u64,
        desired: Option<Settings>,
    ) -> Result<(), String> {
        let result = if desired == self.applied {
            Ok(())
        } else {
            // The running server is replaced or stopped, so its display is no longer one to start a program on; the next
            // server publishes its own once it is ready. A refused change keeps the running one, and its display.
            let display = gnoblin_client::children::withdraw("DISPLAY");
            let session = (self.factory)(desired.clone());
            match control.set_xwayland(session) {
                Ok(()) => {
                    self.applied = desired;
                    // The new session has not failed yet.
                    self.status.lock().unwrap_or_else(PoisonError::into_inner).failed = false;
                    Ok(())
                }
                Err(message) => {
                    if let Some(display) = display {
                        gnoblin_client::children::publish(&[("DISPLAY".to_owned(), display)]);
                    }
                    Err(message)
                }
            }
        };
        self.report(revision);
        result
    }

    /// Reports the X11 state still in force for `revision`, for a configuration that was
    /// accepted without its X11 settings being applied.
    pub(crate) fn report(&self, revision: u64) {
        // The status stays locked until the line is written, so a failure the server reports meanwhile is told after it, for
        // this revision.
        let mut status = self.status.lock().unwrap_or_else(PoisonError::into_inner);
        status.revision = Some(revision);
        let line = x11_report(self.applied.as_ref(), status.failed, revision);
        self.reporter
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write(&line);
    }
}

/// The X11 state report for `revision`: `pending` while the running session is configured and
/// its server has not `failed`, which publishes `DISPLAY` once its server is ready, and `off`
/// when there is no X11 session or its server failed and none has been ready since.
fn x11_report(applied: Option<&Settings>, failed: bool, revision: u64) -> String {
    report::x11(revision, applied.is_some() && !failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gnoblin_config::{Config, Value, XwaylandExtension};

    /// A throwaway `PATH` directory, with an executable `Xwayland` in it when `present`.
    fn search_path(present: bool) -> tempfile::TempDir {
        let directory = tempfile::tempdir().expect("a temporary directory");
        if present {
            let binary = directory.path().join("Xwayland");
            std::fs::write(&binary, "").expect("the binary");
            std::fs::set_permissions(&binary, std::os::unix::fs::PermissionsExt::from_mode(0o755)).expect("executable");
        }
        directory
    }

    /// The `xwayland` section of a document holding `entries`, as the store would hand it over.
    fn section<const N: usize>(entries: [(&str, Value); N]) -> Xwayland {
        Config::from_value(Value::table([("xwayland", Value::table(entries))]))
            .expect("the document is valid")
            .xwayland
            .expect("the section is present")
    }

    #[test]
    fn an_absent_section_starts_with_the_defaults_when_the_binary_is_present() {
        let directory = search_path(true);
        let mut config = SessionConfig::default();
        apply(&mut config, None, Some(directory.path().as_os_str()));
        assert_eq!(config.xwayland, Some(Settings::default()));
    }

    #[test]
    fn every_leaf_maps_into_the_settings() {
        let directory = search_path(true);
        let section = section([
            ("allow-grabs", Value::Bool(true)),
            ("allow-byte-swapped-clients", Value::Bool(true)),
            (
                "grab-access-rules",
                Value::List(vec![Value::string("legacy-app"), Value::string("!blocked-app")]),
            ),
            (
                "disable-extensions",
                Value::List(vec![Value::string("security"), Value::string("xtest")]),
            ),
            ("scaling-factor", Value::Float(1.5)),
        ]);
        let mut config = SessionConfig::default();
        apply(&mut config, Some(&section), Some(directory.path().as_os_str()));

        let settings = config.xwayland.expect("X11 starts");
        assert!(settings.allow_grabs);
        assert!(settings.allow_byte_swapped_clients);
        assert_eq!(settings.grab_access_rules, ["legacy-app", "!blocked-app"]);
        assert_eq!(
            settings.disable_extensions,
            [XwaylandExtension::Security, XwaylandExtension::Xtest]
        );
        assert_eq!(
            settings.scale,
            Settings::scale_from_factor(1.5).expect("1.5 is a scale")
        );
        assert_eq!(settings.runtime_dir, None);
    }

    #[test]
    fn an_empty_table_keeps_the_documented_defaults() {
        let directory = search_path(true);
        let section = section([]);
        assert_eq!(
            settings_for(Some(&section), Some(directory.path().as_os_str())),
            Ok(Some(Settings::default()))
        );
    }

    #[test]
    fn automatic_scaling_maps_to_no_fixed_scale() {
        let directory = search_path(true);
        let section = section([("scaling-factor", Value::Float(0.0))]);
        let settings = settings_for(Some(&section), Some(directory.path().as_os_str()))
            .expect("zero is automatic")
            .expect("X11 starts");
        assert_eq!(settings.scale, None);
    }

    #[test]
    fn a_scale_that_rounds_to_zero_is_refused_naming_the_leaf() {
        // The store refuses the value before the mapper sees it, so the refusal is the
        // store's and must name the leaf.
        let document = Value::table([("xwayland", Value::table([("scaling-factor", Value::Float(0.3))]))]);
        let report = match Config::from_value(document) {
            Ok(_) => panic!("0.3 is refused"),
            Err(report) => format!("{report:?}"),
        };
        assert!(report.contains("scaling-factor"), "{report}");
    }

    #[test]
    fn a_missing_binary_leaves_x11_off() {
        let directory = search_path(false);
        let section = section([("allow-grabs", Value::Bool(true))]);
        let mut config = SessionConfig::default();
        apply(&mut config, Some(&section), Some(directory.path().as_os_str()));
        assert_eq!(config.xwayland, None);

        let mut config = SessionConfig::default();
        apply(&mut config, None, None);
        assert_eq!(config.xwayland, None);
    }

    #[test]
    fn the_x11_report_names_the_revision_and_whether_a_display_is_coming() {
        let settings = Settings::default();
        assert_eq!(x11_report(Some(&settings), false, 7), "x11 7 pending\n");
        assert_eq!(x11_report(None, false, 7), "x11 7 off\n");
        // A configured server that failed brings no display until one is ready again.
        assert_eq!(x11_report(Some(&settings), true, 7), "x11 7 off\n");
    }
}
