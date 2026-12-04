//! The notification daemon the services role serves.
//!
//! `notifications.server` says when Gnoblin claims `org.freedesktop.Notifications` (`auto`: when a plugin serves, `on`: now, `off`:
//! never). The agent is started at once, so a plugin's first `serve` finds the private interface; the value is decided on a thread of its
//! own the way `keyring.enabled` is (`setting` has the rule), because a first boot has no accepted configuration yet and starting the
//! role must not wait for one. Until it is decided the agent behaves as `auto`, which is the default.

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use gnoblin_config::NotificationServer;
use gnoblin_service_notifications::{Mode, Notifications};

use crate::keyring::{CONFIGURATION_POLL, CONFIGURATION_WAIT};
use crate::link::{Host, LinkedAgent, RequestId, RequestOutcome, Tick};
use crate::log;
use crate::setting::{Decision, decide as decide_setting};

/// Decides `notifications.server` for this session: [`decide_setting`] with the value's own parse and default (`auto`).
pub fn decide(
    accepted: impl FnMut() -> Result<Option<(u64, Vec<u8>)>, String>,
    last_accepted: impl FnOnce() -> Result<Option<NotificationServer>, String>,
    wait: Duration,
    poll: Duration,
) -> Decision<NotificationServer> {
    decide_setting(
        accepted,
        gnoblin_config::notification_server_from_document,
        last_accepted,
        NotificationServer::Auto,
        wait,
        poll,
    )
}

/// The agent's mode for a configured value.
#[must_use]
pub fn mode_of(server: NotificationServer) -> Mode {
    match server {
        NotificationServer::Auto => Mode::Auto,
        NotificationServer::On => Mode::On,
        NotificationServer::Off => Mode::Off,
    }
}

/// The notification daemon, as a linked agent: it holds `org.gnoblin.Notifications1` from the start and claims
/// `org.freedesktop.Notifications` as the configuration and a plugin's `serve` say.
#[derive(Default)]
pub struct NotificationsAgent {
    /// The bus connection to serve on. `None` serves on the session bus the environment names, which is the shipped path; a test
    /// serves on a private bus it owns.
    connection: Option<zbus::Connection>,
    /// Held so the agent runs as long as the role does.
    started: Option<Arc<Notifications>>,
}

impl NotificationsAgent {
    /// An agent for the session bus. It has not started.
    #[must_use]
    pub fn new() -> NotificationsAgent {
        NotificationsAgent::default()
    }

    /// Serves on `connection` instead of the session bus the environment names, which a test cannot name without changing the
    /// developer's own.
    #[must_use]
    pub fn on_connection(mut self, connection: zbus::Connection) -> NotificationsAgent {
        self.connection = Some(connection);
        self
    }
}

impl LinkedAgent for NotificationsAgent {
    /// Starts the agent and a thread that decides its mode, and returns at once. `false` when the bus is unavailable or the private
    /// name is taken.
    fn start(&mut self, host: &Host, _deadline: Tick) -> bool {
        let started = match self.connection.clone() {
            Some(connection) => gnoblin_service_notifications::start_on(connection, Mode::Auto),
            None => gnoblin_service_notifications::start(Mode::Auto),
        };
        let Some(agent) = started.map(Arc::new) else {
            return false;
        };
        let deciding = Arc::clone(&agent);
        let host = host.clone();
        let spawned = thread::Builder::new()
            .name("gnoblin-notifications-config".to_owned())
            .spawn(move || {
                let decision = decide(
                    || host.configuration().map_err(|error| format!("{error:?}")),
                    gnoblin_config::last_good_notification_server_from_environment,
                    CONFIGURATION_WAIT,
                    CONFIGURATION_POLL,
                );
                log::info!(
                    area = "services",
                    server = ?decision.value,
                    source = %decision.source,
                    reason = %decision.reason,
                    "notifications.server decided"
                );
                deciding.set_mode(mode_of(decision.value));
            });
        if let Err(error) = spawned {
            log::warn!(area = "services", %error, "the notification agent cannot start its decision thread; it serves as auto");
        }
        self.started = Some(agent);
        true
    }

    fn answer(&self, _request: RequestId, _outcome: &RequestOutcome) {}
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gnoblin_config::NotificationServer;

    use super::{decide, mode_of};
    use crate::setting::Source;
    use gnoblin_service_notifications::Mode;

    fn document(server: &str) -> Vec<u8> {
        format!(r#"{{"notifications":{{"server":"{server}"}}}}"#).into_bytes()
    }

    const WAIT: Duration = Duration::from_millis(40);

    #[test]
    fn an_accepted_configuration_decides_at_once() {
        let decision = decide(
            || Ok(Some((3, document("on")))),
            || Ok(Some(NotificationServer::Off)),
            WAIT,
            Duration::ZERO,
        );
        assert_eq!(decision.value, NotificationServer::On);
        assert_eq!(decision.source, Source::Accepted { revision: 3 });
    }

    #[test]
    fn with_nothing_accepted_the_last_accepted_file_decides_and_then_the_default() {
        let decision = decide(|| Ok(None), || Ok(Some(NotificationServer::Off)), WAIT, Duration::ZERO);
        assert_eq!(decision.value, NotificationServer::Off);
        assert_eq!(decision.source, Source::LastAccepted);
        let decision = decide(|| Ok(None), || Ok(None), WAIT, Duration::ZERO);
        assert_eq!(decision.value, NotificationServer::Auto, "the schema default");
        assert_eq!(decision.source, Source::Default);
    }

    #[test]
    fn an_accepted_document_without_the_key_is_auto() {
        let decision = decide(
            || Ok(Some((1, b"{}".to_vec()))),
            || Ok(Some(NotificationServer::Off)),
            WAIT,
            Duration::ZERO,
        );
        assert_eq!(decision.value, NotificationServer::Auto);
    }

    #[test]
    fn each_value_maps_to_the_mode_the_agent_takes() {
        assert_eq!(mode_of(NotificationServer::Auto), Mode::Auto);
        assert_eq!(mode_of(NotificationServer::On), Mode::On);
        assert_eq!(mode_of(NotificationServer::Off), Mode::Off);
    }
}
