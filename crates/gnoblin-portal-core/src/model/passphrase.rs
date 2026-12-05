//! The passphrase dialog: what the keyring's prompt (`prompt.secret`) and polkit's authentication ask the user.
//!
//! The compositor holds the request, runs the check (the keyring relay, or polkit's helper and PAM) and decides; the dialog
//! only shows what it is told and hands back what the user typed or chose ([`PassphraseReply`]). An authentication can ask
//! several times in one request (PAM asks for a password, then perhaps a token, and asks again after a wrong one), so the
//! compositor sends the dialog again with each step ([`Passphrase::state`]), and the provider shows the new step in the dialog
//! that is already open.

use gnoblin_secret::SecretText;

/// What the passphrase is for, which decides the dialog's heading and whether it offers accounts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassphraseKind {
    /// A keyring asks for the passphrase that unlocks it.
    Keyring,
    /// polkit asks the user to authenticate an action as one of the accounts it offered.
    Authentication,
}

/// Where the dialog is in its request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PassphraseState {
    /// The check is running or starting: the entry takes nothing until the next step.
    Waiting,
    /// The check asks for text: `prompt` is what it asks (`Password:`), and `echo` whether the answer may be shown as typed (a
    /// user name or a token, never a password).
    Asking {
        /// The question, as the check wrote it.
        prompt: String,
        /// Whether the typed text may be shown.
        echo: bool,
    },
    /// The request cannot go on (no account can authenticate, too many attempts): the dialog only offers to close.
    Failed(String),
}

/// A line under the entry: what the check said last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PassphraseNotice {
    /// The text, as the check wrote it.
    pub text: String,
    /// Whether it reports a failure (a wrong password) rather than information.
    pub error: bool,
}

/// The passphrase dialog the compositor sends a provider, and sends again with each step of the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Passphrase {
    /// What the passphrase is for.
    pub kind: PassphraseKind,
    /// The heading. Empty for the kind's own.
    pub title: String,
    /// What the requester says it needs the passphrase for.
    pub message: String,
    /// Who asks: the keyring or application for a keyring prompt, the requesting program for polkit.
    pub requester: String,
    /// The polkit action, for the user who wants to know exactly what is asked. Empty for a keyring prompt.
    pub action: String,
    /// The accounts polkit offered, by name, the user's own first. Empty for a keyring prompt.
    pub accounts: Vec<String>,
    /// The account being authenticated: an index into `accounts`.
    pub account: usize,
    /// Where the request is.
    pub state: PassphraseState,
    /// What the check said last, if anything.
    pub notice: Option<PassphraseNotice>,
}

impl Passphrase {
    /// A keyring prompt that asks for its passphrase at once.
    #[must_use]
    pub fn keyring(title: impl Into<String>, message: impl Into<String>, requester: impl Into<String>) -> Self {
        Self {
            kind: PassphraseKind::Keyring,
            title: title.into(),
            message: message.into(),
            requester: requester.into(),
            action: String::new(),
            accounts: Vec::new(),
            account: 0,
            state: PassphraseState::Asking {
                prompt: String::new(),
                echo: false,
            },
            notice: None,
        }
    }

    /// Whether the entry takes text now.
    #[must_use]
    pub const fn asking(&self) -> bool {
        matches!(self.state, PassphraseState::Asking { .. })
    }
}

/// What the user did in a passphrase dialog that does not end the request. Cancelling ends it, as any dialog's cancel does
/// (`cancelled(user)`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PassphraseReply {
    /// The text typed at the entry, sent with Enter. The dialog waits for the next step.
    Answer(SecretText),
    /// The user chose another of the offered accounts: an index into [`Passphrase::accounts`]. The check starts again for it.
    Account(usize),
}
