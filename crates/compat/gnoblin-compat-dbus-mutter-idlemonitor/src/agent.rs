//! The `org.gnome.Mutter.IdleMonitor` adapter, linked into the services role.
//!
//! Screensavers and `gsd-power` need this name, so the adapter is on by default. This module
//! is the composition the `gnoblin` binary makes: it opens its own compositor subscription,
//! serves `org.gnome.Mutter.IdleMonitor` on the session bus, republishes the idle counter when
//! the compositor's object graph changes, and fires the watches callers registered.
//!
//! The gate is built from the mode the role is given. A session bus, a taken name or a
//! compositor that is not there is logged and skipped.

use crate::{IdleLink, IdleMonitorService, export, watch_callers};
use futures_lite::future::block_on;
use gnoblin_compat_core::{CallerContext, Gate, LockState, Mode};

use gnoblin_client::{Client, UnixTransport, socket_path};
use gnoblin_proto::Version;
use gnoblin_service_core::{Host, LinkedAgent, RequestId, RequestOutcome, Tick};
use zbus::Connection;

use crate::log;

/// The version this adapter's compositor subscription speaks.
const CLIENT_VERSION: Version = {
    let (major, minor, patch) = gnoblin_proto::IPC_VERSION;
    Version::new(major, minor, patch)
};

/// The compositor subscription the adapter reads the idle counter from.
fn connect_link() -> Result<IdleLink<UnixTransport>, String> {
    let path = socket_path(|name| std::env::var(name).ok())?;
    let transport = UnixTransport::connect(&path).map_err(|error| error.to_string())?;
    let client = Client::connect(transport, CLIENT_VERSION).map_err(|error| error.to_string())?;
    IdleLink::connect(client).map_err(|error| error.to_string())
}

/// The idle monitor adapter as a linked agent of the services role.
pub struct MutterIdleMonitor {
    mode: Mode,
}

impl MutterIdleMonitor {
    /// An adapter that has not started, gated by `mode`: it serves nothing until the role
    /// starts it.
    pub fn new(mode: Mode) -> MutterIdleMonitor {
        MutterIdleMonitor { mode }
    }
}

impl LinkedAgent for MutterIdleMonitor {
    fn start(&mut self, _host: &Host, _deadline: Tick) -> bool {
        let connection = match block_on(Connection::session()) {
            Ok(connection) => connection,
            Err(error) => {
                log::info!(area = "services", %error, "no session bus, so no idle monitor adapter");
                return false;
            }
        };
        let mut link = match connect_link() {
            Ok(link) => link,
            Err(error) => {
                log::warn!(area = "services", %error, "the idle monitor adapter has no compositor link");
                return false;
            }
        };
        let gate = Gate::new(self.mode, CallerContext::UNSANDBOXED, LockState::Unlocked);
        let service = match IdleMonitorService::with_gate(gate) {
            Ok(service) => service,
            Err(error) => {
                log::error!(area = "services", adapter = "gnoblin-compat-dbus-mutter-idlemonitor", %error, "the idle monitor adapter refused its support matrix");
                return false;
            }
        };
        if let Err(error) = block_on(export(&connection, &service)) {
            log::warn!(area = "services", %error, "the idle monitor name is unavailable");
            return false;
        }
        if let Err(error) = block_on(service.publish(link.state())) {
            log::warn!(area = "services", %error, "the idle monitor could not publish its counter");
        }
        // The caller watch ends only when the connection does. It gets its own thread: running it
        // here would block `start`, and the role would never report ready.
        let watched = connection.clone();
        let watching = service.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("gnoblin-idlemonitor-callers".to_owned())
            .spawn(move || block_on(watch_callers(watched, watching)))
        {
            log::warn!(area = "services", %error, "the idle monitor could not watch caller lifetimes");
        }
        let handle = std::thread::Builder::new()
            .name("gnoblin-idlemonitor".to_owned())
            .spawn(move || {
                // The connection lives as long as the loop: dropping it releases the name.
                let _connection = connection;
                loop {
                    match link.advance() {
                        Ok(true) => {
                            if let Err(error) = block_on(service.publish(link.state())) {
                                log::debug!(area = "services", %error, "the idle monitor did not publish");
                            }
                        }
                        Ok(false) => {
                            log::info!(area = "services", "the compositor link ended; idle monitor stops");
                            break;
                        }
                        Err(error) => {
                            log::warn!(area = "services", %error, "the idle monitor link failed");
                            break;
                        }
                    }
                }
            });
        match handle {
            Ok(_) => true,
            Err(error) => {
                log::warn!(area = "services", %error, "the idle monitor loop could not be started");
                false
            }
        }
    }

    fn answer(&self, _request: RequestId, _outcome: &RequestOutcome) {
        // This adapter offers no requests, so no outcome is its own.
    }
}
