//! Problems and warnings, each naming the place that caused it.

use std::path::PathBuf;

use crate::source::{Sources, Span};

/// How bad a [`Diagnostic`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    /// The document cannot be used.
    Error,
    /// The document is used, and the user should know.
    Warning,
}

impl Severity {
    /// `error` or `warning`, the word a command prints before the message.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

/// One problem: a place and what is wrong there.
#[derive(Clone, Debug, PartialEq)]
pub struct Diagnostic {
    /// How bad it is.
    pub severity: Severity,
    /// Where it is, or `None` for a problem with a whole file that cannot be read (then [`Diagnostic::file`] says which).
    pub span: Option<Span>,
    /// The file, when there is no span.
    pub file: Option<PathBuf>,
    /// What is wrong, as one line.
    pub message: String,
}

impl Diagnostic {
    /// An error at a place.
    #[must_use]
    pub fn error(span: Option<Span>, message: String) -> Self {
        Self {
            severity: Severity::Error,
            span,
            file: None,
            message,
        }
    }

    /// A warning at a place.
    #[must_use]
    pub fn warning(span: Option<Span>, message: String) -> Self {
        Self {
            severity: Severity::Warning,
            span,
            file: None,
            message,
        }
    }

    /// An error about a file as a whole.
    #[must_use]
    pub fn file_error(file: PathBuf, message: String) -> Self {
        Self {
            severity: Severity::Error,
            span: None,
            file: Some(file),
            message,
        }
    }

    /// `file:line:column: message`, or `file: message` for a problem with a whole file.
    #[must_use]
    pub fn render(&self, sources: &Sources) -> String {
        match (&self.span, &self.file) {
            (Some(span), _) => format!("{}: {}", sources.locate(*span), self.message),
            (None, Some(file)) => format!("{}: {}", sources.display_path(file), self.message),
            (None, None) => self.message.clone(),
        }
    }

    /// [`Diagnostic::render`] with the severity word in front: `error: config.kdl:3:1: ...`.
    #[must_use]
    pub fn render_with_severity(&self, sources: &Sources) -> String {
        format!("{}: {}", self.severity.word(), self.render(sources))
    }
}
