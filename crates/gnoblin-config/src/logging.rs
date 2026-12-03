//! The `logging` section, read before the log is installed.
//!
//! A process reads this section before its subscriber exists, so it cannot report a problem
//! with the configuration through the log. [`logging_from_environment`] therefore returns the
//! problem as an error, and the caller reports it once logging is up.

use crate::kdl::startup_document;
use crate::{Environment, Logging, Store};

/// The `logging` section of the configuration this process starts from: the `config.kdl` there is, else the last accepted
/// configuration.
///
/// With no state directory and no `config.kdl`, or no configuration file at all, there is nothing to read, and the defaults
/// apply. A configuration that exists but cannot be read is an error: the defaults still apply, and the caller says why.
///
/// # Errors
///
/// A human-readable description when the last accepted configuration cannot be read.
pub fn logging_from_environment() -> Result<Logging, String> {
    logging_in(Store::from_env().as_ref(), &Environment::from_env())
}

/// [`logging_from_environment`] for a given state directory and environment.
///
/// # Errors
///
/// A human-readable description when the last accepted configuration cannot be read.
pub fn logging_in(store: Option<&Store>, environment: &Environment) -> Result<Logging, String> {
    Ok(startup_document(store, environment)?
        .and_then(|config| config.logging)
        .unwrap_or_default())
}
