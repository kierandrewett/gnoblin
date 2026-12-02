//! The `notifications` section: when Gnoblin claims `org.freedesktop.Notifications`.
//!
//! `notifications.server` is `auto` (the default), `on` or `off`. The services role reads it once, when it starts, the way it reads
//! `keyring.enabled` (`gnoblin_services_role::keyring::decide`): from the configuration the compositor accepted in this session, and from
//! the last accepted file only when none arrives.

use crate::{Config, Environment, NotificationServer, Store, locate};

impl Config {
    /// The value of `notifications.server`. An absent section or field is `auto`, as the schema default says.
    #[must_use]
    pub fn notification_server(&self) -> NotificationServer {
        self.notifications
            .as_ref()
            .and_then(|section| section.server)
            .unwrap_or(NotificationServer::Auto)
    }
}

/// `notifications.server` of a configuration document, as the compositor sends it.
///
/// # Errors
///
/// A human-readable description when the document is not a configuration.
pub fn notification_server_from_document(document: &[u8]) -> Result<NotificationServer, String> {
    Config::from_json_bytes(document)
        .map(|config| config.notification_server())
        .map_err(|problem| format!("configuration not readable: {problem}"))
}

/// `notifications.server` of the last accepted configuration, or `None` when there is no last accepted file to read.
///
/// # Errors
///
/// A human-readable description when the last accepted configuration exists but cannot be read.
pub fn last_good_notification_server_from_environment() -> Result<Option<NotificationServer>, String> {
    let Some(store) = Store::from_env() else {
        return Ok(None);
    };
    let Ok(path) = locate(&Environment::from_env()) else {
        return Ok(None);
    };
    match store.load(path.path()) {
        Ok(stored) => Ok(Some(stored.config.notification_server())),
        Err(error) if error.is_absent() => Ok(None),
        Err(error) => Err(format!("configuration not readable: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::notification_server_from_document;
    use crate::NotificationServer;

    #[test]
    fn an_absent_section_or_field_is_auto() {
        assert_eq!(notification_server_from_document(br"{}"), Ok(NotificationServer::Auto));
        assert_eq!(
            notification_server_from_document(br#"{"notifications":{}}"#),
            Ok(NotificationServer::Auto)
        );
    }

    #[test]
    fn each_spelling_reads_as_its_value() {
        for (spelling, expected) in [
            ("auto", NotificationServer::Auto),
            ("on", NotificationServer::On),
            ("off", NotificationServer::Off),
        ] {
            let document = format!(r#"{{"notifications":{{"server":"{spelling}"}}}}"#);
            assert_eq!(notification_server_from_document(document.as_bytes()), Ok(expected));
        }
    }

    #[test]
    fn a_document_that_is_not_a_configuration_is_an_error() {
        assert!(notification_server_from_document(b"not json").is_err());
    }
}
