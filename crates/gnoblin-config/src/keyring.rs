//! The `keyring` section: whether Gnoblin runs its built-in keyring.
//!
//! `crates/gnoblin-service-keyring/DESIGN.md` ("Coexistence"): Gnoblin serves the Secret Service name and the Secret
//! portal only when `keyring.enabled` is true, which is the default. Gnoblin does not need to know
//! which other program holds the name when it is off. The services role and the portal relay read
//! the same rule from here, so they cannot disagree about it.
//!
//! The services role does not read the last accepted file as its source of truth. It takes the
//! flag from the configuration the compositor has accepted in this session, and reads the last
//! accepted file only when no accepted configuration arrives. See [`keyring_enabled_from_document`]
//! and [`last_good_keyring_enabled_from_environment`].

use std::path::Path;

use crate::kdl::startup_document;
use crate::{Config, Environment, Store};

impl Config {
    /// Whether `keyring.enabled` is true. An absent section or field leaves the built-in keyring
    /// on, as the schema default does.
    #[must_use]
    pub fn keyring_enabled(&self) -> bool {
        self.keyring
            .as_ref()
            .and_then(|section| section.enabled)
            .unwrap_or(true)
    }
}

/// Whether `keyring.enabled` is true in a configuration document, as the compositor sends it.
///
/// # Errors
///
/// A human-readable description when the document is not a configuration.
pub fn keyring_enabled_from_document(document: &[u8]) -> Result<bool, String> {
    Config::from_json_bytes(document)
        .map(|config| config.keyring_enabled())
        .map_err(|problem| format!("configuration not readable: {problem}"))
}

/// Whether the last accepted configuration enables Gnoblin's built-in keyring.
///
/// With no state directory or no configuration file, the keyring stays on, as the default is. A
/// configuration that exists but cannot be read is an error: the caller keeps the default and
/// says why.
///
/// # Errors
///
/// A human-readable description when the last accepted configuration cannot be read.
pub fn keyring_enabled_from_environment() -> Result<bool, String> {
    last_good_keyring_enabled_from_environment().map(|flag| flag.unwrap_or(true))
}

/// The `keyring.enabled` flag of the configuration this process starts from (the `config.kdl` there is, else the last accepted
/// file), or `None` when there is none to read.
///
/// # Errors
///
/// A human-readable description when the last accepted configuration exists but cannot be read.
pub fn last_good_keyring_enabled_from_environment() -> Result<Option<bool>, String> {
    keyring_enabled_in(Store::from_env().as_ref(), &Environment::from_env())
}

/// [`last_good_keyring_enabled_from_environment`] for a given state directory and environment.
///
/// # Errors
///
/// A human-readable description when the last accepted configuration exists but cannot be read.
pub fn keyring_enabled_in(store: Option<&Store>, environment: &Environment) -> Result<Option<bool>, String> {
    Ok(startup_document(store, environment)?.map(|config| config.keyring_enabled()))
}

/// Whether the document at `source`, read through `store`, enables the built-in keyring. The
/// caller keeps the default when there is no document.
///
/// # Errors
///
/// A human-readable description when the document exists but cannot be read.
pub fn keyring_enabled_from_store(store: &Store, source: &Path) -> Result<bool, String> {
    last_good_keyring_enabled_from_store(store, source).map(|flag| flag.unwrap_or(true))
}

/// The flag of the document at `source`, read through `store`. `None` when there is no document for that file: none was kept, or
/// the one that was kept came from another configuration file.
///
/// # Errors
///
/// A human-readable description when the document exists but cannot be read.
pub fn last_good_keyring_enabled_from_store(store: &Store, source: &Path) -> Result<Option<bool>, String> {
    match store.load(source) {
        Ok(stored) => Ok(Some(stored.config.keyring_enabled())),
        Err(error) if error.is_absent() || error.is_other_source() => Ok(None),
        Err(error) => Err(format!("configuration not readable: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use crate::{Config, Value};

    use super::keyring_enabled_from_document;

    fn config_with(document: Value) -> Config {
        Config::from_value(document).expect("the document is accepted")
    }

    fn enabled(flag: bool) -> Value {
        Value::table([("keyring", Value::table([("enabled", Value::Bool(flag))]))])
    }

    #[test]
    fn the_built_in_keyring_is_on_when_the_section_is_absent() {
        assert!(config_with(Value::table([])).keyring_enabled());
    }

    #[test]
    fn the_built_in_keyring_is_on_by_default_when_the_section_has_no_field() {
        let document = Value::table([("keyring", Value::table([]))]);
        assert!(config_with(document).keyring_enabled());
    }

    #[test]
    fn the_built_in_keyring_follows_the_enabled_flag() {
        assert!(config_with(enabled(true)).keyring_enabled());
        assert!(!config_with(enabled(false)).keyring_enabled());
    }

    #[test]
    fn a_document_as_the_compositor_sends_it_carries_the_flag() {
        assert_eq!(
            keyring_enabled_from_document(br#"{"keyring":{"enabled":false}}"#),
            Ok(false)
        );
        assert_eq!(
            keyring_enabled_from_document(br#"{"keyring":{"enabled":true}}"#),
            Ok(true)
        );
        assert_eq!(keyring_enabled_from_document(br"{}"), Ok(true));
    }

    #[test]
    fn a_document_that_is_not_a_configuration_is_an_error_not_a_default() {
        assert!(keyring_enabled_from_document(b"not json").is_err());
    }
}
