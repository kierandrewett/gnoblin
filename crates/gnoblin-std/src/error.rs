//! Errors from the std library, as a Rust type.
//!
//! A std call returns zero or a positive value for success and a negative `E_*` code for a failure, with the text in the library's
//! per-thread last-error slot. [`Error`] is that pair, read once at the point of failure so a later call cannot overwrite the text.
//! The kinds are the core's ([`ErrorKind`]), because the codes are the same.

use std::fmt;

use gnoblin_core::host::CoreError;
pub use gnoblin_core::host::ErrorKind;
use gnoblin_object::Fail;

/// A failed call: what kind of failure, and the library's text for it. A failure of the object protocol keeps the whole [`Fail`] it
/// came from ([`Error::failure`]), so its script code, kind and site survive `?` and the way back into a `Fail`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
    message: String,
    failure: Option<Box<Fail>>,
}

/// The result of a std call.
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>) -> Error {
        Error {
            kind,
            message: message.into(),
            failure: None,
        }
    }

    /// The kind of failure.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The library's text, which may be empty. A failure of the object protocol puts the site it names first (`Workspace#2.layout: ...`).
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The failure of the object protocol this error came from, with its script code ([`Fail::reason`]), its kind ([`Fail::kind`])
    /// and its site ([`Fail::target`]); none for a failure of the library's own table.
    pub fn failure(&self) -> Option<&Fail> {
        self.failure.as_deref()
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.message.is_empty() {
            write!(f, "{:?}", self.kind)
        } else {
            f.write_str(&self.message)
        }
    }
}

impl std::error::Error for Error {}

impl From<CoreError> for Error {
    fn from(error: CoreError) -> Error {
        Error {
            kind: error.kind(),
            message: error.to_string(),
            failure: error.failure().cloned().map(Box::new),
        }
    }
}

impl From<Fail> for Error {
    fn from(fail: Fail) -> Error {
        Error {
            kind: ErrorKind::from_code(fail.code),
            message: fail.full_text(),
            failure: Some(Box::new(fail)),
        }
    }
}

/// What a handler of a typed class answers the library's errors as: `?` on a std call (`gnoblin.objects()?.std()?`) inside a closure that returns
/// `Result<_, Fail>` ends the handler with the library's failure: the object protocol's as it was, any other with its kind as the code
/// and its text as the message.
impl From<Error> for Fail {
    fn from(error: Error) -> Fail {
        match error.failure {
            Some(failure) => *failure,
            None => Fail::new(error.kind.code(), error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use gnoblin_object::ErrorCode;

    use super::*;

    #[test]
    fn a_failure_of_the_object_protocol_keeps_its_code_and_site_through_the_error() {
        let fail = Fail::refused(ErrorCode::AlreadyExists, "the id is taken").at("Workspaces.add");
        let error = Error::from(fail.clone());
        assert_eq!(error.to_string(), "Workspaces.add: the id is taken");
        assert_eq!(Fail::from(error), fail, "already_exists comes back, not denied");
        assert_eq!(Fail::from(Error::from(CoreError::from(fail.clone()))), fail);
    }
}
