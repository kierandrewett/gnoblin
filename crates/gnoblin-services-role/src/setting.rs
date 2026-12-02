//! Deciding a setting the services role reads once, when it starts.
//!
//! `keyring.enabled` and `notifications.server` are read the same way, and for the same reason. The flag comes from the configuration
//! the compositor has accepted in this session, not from the last accepted file: on a first boot that file does not exist until the
//! runtime has evaluated the user's config and the compositor has committed it, which is after the services role starts. So the
//! decision goes in this order:
//!
//! 1. A configuration the compositor has already accepted in this session.
//! 2. An accepted configuration, waited for at most the `wait` given.
//! 3. The last accepted file, then the schema default.
//!
//! [`decide`] is that rule. An agent runs it on its own thread, so starting the role never blocks on the compositor.

use std::fmt;
use std::thread;
use std::time::{Duration, Instant};

/// Where the value an agent acted on came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The compositor accepted this configuration revision in this session.
    Accepted {
        /// The revision the compositor reported.
        revision: u64,
    },
    /// No accepted configuration arrived in time, and the last accepted file decided.
    LastAccepted,
    /// No accepted configuration arrived and there is no readable last accepted file, so the schema default decided.
    Default,
}

impl fmt::Display for Source {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Accepted { revision } => write!(formatter, "accepted revision {revision}"),
            Source::LastAccepted => formatter.write_str("last accepted file"),
            Source::Default => formatter.write_str("schema default"),
        }
    }
}

/// The outcome of [`decide`]: the value, where it came from, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision<T> {
    /// What the setting is.
    pub value: T,
    /// Which source it came from.
    pub source: Source,
    /// A human-readable reason for the source, for the log.
    pub reason: String,
}

/// Decides a setting for this session.
///
/// `accepted` is asked for the compositor's accepted configuration on every poll, until it has one or `wait` has passed. An accepted
/// document decides at once, through `parse`. A document `parse` cannot read also decides at once, by falling back, because the
/// compositor only accepts documents its runtime validated. A read error is kept as the reason, and polling continues.
///
/// `last_accepted` is read only when nothing else decided. It returns the value of the last accepted file, or `None` when there is no
/// such file. `default` is the schema default.
pub fn decide<T>(
    mut accepted: impl FnMut() -> Result<Option<(u64, Vec<u8>)>, String>,
    parse: impl Fn(&[u8]) -> Result<T, String>,
    last_accepted: impl FnOnce() -> Result<Option<T>, String>,
    default: T,
    wait: Duration,
    poll: Duration,
) -> Decision<T> {
    let started = Instant::now();
    let mut last_problem = None;
    loop {
        match accepted() {
            Ok(Some((revision, document))) => {
                return match parse(&document) {
                    Ok(value) => Decision {
                        value,
                        source: Source::Accepted { revision },
                        reason: format!("configuration revision {revision} was accepted this session"),
                    },
                    Err(problem) => fallback(
                        last_accepted,
                        default,
                        format!("accepted configuration revision {revision} is unreadable: {problem}"),
                    ),
                };
            }
            Ok(None) => {}
            Err(problem) => last_problem = Some(problem),
        }
        let elapsed = started.elapsed();
        if elapsed >= wait {
            break;
        }
        thread::sleep(poll.min(wait - elapsed));
    }
    let reason = match last_problem {
        Some(problem) => format!("no accepted configuration within {wait:?} (last error: {problem})"),
        None => format!("no accepted configuration within {wait:?}"),
    };
    fallback(last_accepted, default, reason)
}

/// The decision when no accepted configuration decided: the last accepted file, else the default.
fn fallback<T>(last_accepted: impl FnOnce() -> Result<Option<T>, String>, default: T, reason: String) -> Decision<T> {
    match last_accepted() {
        Ok(Some(value)) => Decision {
            value,
            source: Source::LastAccepted,
            reason: format!("{reason}; the last accepted file decides"),
        },
        Ok(None) => Decision {
            value: default,
            source: Source::Default,
            reason: format!("{reason}; there is no last accepted file, so the schema default decides"),
        },
        Err(problem) => Decision {
            value: default,
            source: Source::Default,
            reason: format!(
                "{reason}; the last accepted file is unreadable ({problem}), so the schema default decides"
            ),
        },
    }
}
