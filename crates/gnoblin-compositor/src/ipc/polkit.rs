//! The compositor's polkit authentication: the helper it runs for whoever the user is, and the dialog steps it asks the
//! dialog provider to show.
//!
//! polkitd asks the services role's agent to authenticate somebody, and the agent offers the request to the
//! compositor on `auth.polkit` ([`super::requests`]). Nothing that draws, and nothing a script wrote, decides
//! whether the password was right: [`PolkitDialog`] runs polkit's own `polkit-agent-helper-1` for the identity the user
//! chose with the request's cookie, turns each PAM prompt, message and failure the helper sends into the next step of a
//! passphrase dialog ([`Passphrase`]), hands the answer the user typed to the helper, and reports
//! [`PolkitOutcome::Authenticated`] only when the helper itself says `SUCCESS`. The helper has by then told polkitd, which is
//! the authority. One request may ask several times (a password, then a token; a wrong password asks again).
//!
//! [`PolkitDialog`] never touches a socket or the screen. [`super::secret::SecretService`] sends its steps to the dialog
//! provider and gives it the user's replies; the provider draws.
//!
//! # Failure modes first
//!
//! 1. **The helper is missing or cannot start.** The step says why and only Close is left; the request ends unauthenticated
//!    when the user closes it, or at its deadline: `a_missing_helper_is_said_and_fails_closed`.
//! 2. **The password is wrong.** The helper's own message is shown and a new helper starts for the same identity,
//!    up to [`MAX_FAILURES`] times, after which the dialog offers only Close:
//!    `a_wrong_password_shows_the_helpers_message_and_asks_again`, `too_many_failures_end_the_attempt`.
//! 3. **The user cancels, or the dialog is dropped** (the request timed out, polkitd cancelled it, the session
//!    locked, no provider can show it). The helper is killed and reaped with its session: `cancel_kills_the_helper`.
//! 4. **The password leaks.** It is a [`gnoblin_secret::SecretText`] from the provider's reply to the helper's input; no
//!    line here logs more than a request-level event: `nothing_the_dialog_formats_holds_the_password`.

use std::path::PathBuf;

use gnoblin_polkit_auth::{
    AuthIdentity, AuthRequest, HelperError, HelperEvent, HelperSession, current_uid, locate_helper,
};
use gnoblin_portal_core::model::{Passphrase, PassphraseKind, PassphraseNotice, PassphraseReply, PassphraseState};

/// How many attempts may fail before the dialog stops asking. PAM's own lockout (faillock) usually acts first; this
/// keeps a stack that never locks out from being guessed at through an open dialog.
pub(crate) const MAX_FAILURES: u32 = 5;

/// What the dialog says after a failure the helper gave no message for.
const TRY_AGAIN: &str = "Sorry, that didn't work. Please try again.";

/// Where the helper is: a path a test or a distribution fixed, or wherever [`locate_helper`] finds it.
#[derive(Clone, Debug, Default)]
pub(crate) struct HelperPath(Option<PathBuf>);

impl HelperPath {
    /// A helper at `path`, whether or not it exists: a missing one is the dialog's error to show.
    pub(crate) fn fixed(path: PathBuf) -> Self {
        Self(Some(path))
    }

    fn locate(&self) -> Result<PathBuf, HelperError> {
        match &self.0 {
            Some(path) => Ok(path.clone()),
            None => locate_helper(),
        }
    }
}

/// How the dialog ended.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PolkitOutcome {
    /// The helper said `SUCCESS` for this identity, written as polkit writes it: `unix-user:alice`.
    Authenticated { identity: String },
}

/// What one [`PolkitDialog::advance`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct PolkitStep {
    /// The dialog's step changed, so the provider must be sent it.
    pub changed: bool,
    /// How the dialog ended, once it did.
    pub outcome: Option<PolkitOutcome>,
}

/// One polkit request: the step the dialog shows and the helper behind it.
pub(crate) struct PolkitDialog {
    passphrase: Passphrase,
    cookie: String,
    helper: HelperPath,
    session: Option<HelperSession>,
    failures: u32,
    /// Whether the helper sent an error message in the current attempt, so a failure that follows is not told twice.
    said: bool,
}

impl PolkitDialog {
    /// The dialog for `request`, offering the identity the user is most likely to be first: themselves, when polkit offered
    /// them. No helper runs until [`PolkitDialog::begin`].
    pub(crate) fn new(request: AuthRequest, helper: HelperPath) -> Self {
        let own = current_uid();
        let mut users: Vec<(bool, String)> = request
            .identities
            .iter()
            .filter_map(|identity| match identity {
                AuthIdentity::UnixUser { uid } => {
                    gnoblin_polkit_auth::name_of(*uid).map(|name| (Some(*uid) != own, name))
                }
                // A group or netgroup is expanded to its users by polkitd; a kind that is left has no helper.
                AuthIdentity::Other { .. } => None,
            })
            .collect();
        // Stable: the user's own account first, the others as polkit listed them.
        users.sort_by_key(|(other, _)| *other);
        let accounts: Vec<String> = users.into_iter().map(|(_, name)| name).collect();
        let passphrase = Passphrase {
            kind: PassphraseKind::Authentication,
            title: String::new(),
            message: request.message,
            requester: request.requester,
            action: request.action_id,
            accounts,
            account: 0,
            state: PassphraseState::Waiting,
            notice: None,
        };
        let mut dialog = Self {
            passphrase,
            cookie: request.cookie,
            helper,
            session: None,
            failures: 0,
            said: false,
        };
        if dialog.passphrase.accounts.is_empty() {
            dialog.fail("None of the accounts polkit offered can authenticate on this machine.");
        }
        dialog
    }

    /// Starts the helper for the first account, once the dialog is shown.
    pub(crate) fn begin(&mut self) {
        if !self.failed() {
            self.start(0);
        }
    }

    /// The step the dialog shows now.
    pub(crate) fn passphrase(&self) -> &Passphrase {
        &self.passphrase
    }

    /// Whether the request cannot go on, so the dialog only offers Close.
    pub(crate) fn failed(&self) -> bool {
        matches!(self.passphrase.state, PassphraseState::Failed(_))
    }

    /// Whether PAM is waiting for an answer.
    #[cfg(test)]
    pub(crate) fn is_asking(&self) -> bool {
        self.passphrase.asking()
    }

    /// The user ended the request: the helper is killed and reaped.
    pub(crate) fn cancel(&mut self) {
        self.session = None;
    }

    /// What the user answered: a typed answer goes to the helper, and another account starts a helper for it.
    pub(crate) fn reply(&mut self, reply: PassphraseReply) {
        match reply {
            PassphraseReply::Answer(answer) => {
                if !self.passphrase.asking() {
                    return;
                }
                // The provider's dialog waits for the next step; so does this one.
                self.passphrase.state = PassphraseState::Waiting;
                // The answer is wiped when it drops at the end of this arm, whether or not the helper took it.
                let sent = self.session.as_mut().map(|session| session.respond(&answer));
                if let Some(Err(error)) = sent {
                    self.session = None;
                    self.fail(error.to_string());
                }
            }
            PassphraseReply::Account(index) => {
                if self.failed() || index >= self.passphrase.accounts.len() {
                    return;
                }
                self.failures = 0;
                self.passphrase.notice = None;
                self.start(index);
            }
        }
    }

    /// Acts on what the helper said since the last call, without waiting.
    pub(crate) fn advance(&mut self) -> PolkitStep {
        let mut step = PolkitStep::default();
        let events = self.session.as_mut().map(HelperSession::poll).unwrap_or_default();
        for event in events {
            step.changed = true;
            match event {
                HelperEvent::Prompt { text, echo } => {
                    if !self.failed() {
                        self.passphrase.state = PassphraseState::Asking { prompt: text, echo };
                    }
                }
                HelperEvent::Info(text) => self.notice(text, false),
                HelperEvent::Error(text) => {
                    self.said = true;
                    self.notice(text, true);
                }
                HelperEvent::Success => {
                    self.session = None;
                    let user = self
                        .passphrase
                        .accounts
                        .get(self.passphrase.account)
                        .cloned()
                        .unwrap_or_default();
                    step.outcome = Some(PolkitOutcome::Authenticated {
                        identity: format!("unix-user:{user}"),
                    });
                    return step;
                }
                HelperEvent::Failure => {
                    self.session = None;
                    self.failures += 1;
                    if self.failures >= MAX_FAILURES {
                        self.fail("Too many failed attempts.");
                    } else {
                        if !self.said {
                            self.notice(TRY_AGAIN.to_owned(), true);
                        }
                        self.start(self.passphrase.account);
                    }
                }
            }
        }
        step
    }

    fn notice(&mut self, text: String, error: bool) {
        self.passphrase.notice = Some(PassphraseNotice { text, error });
    }

    /// Ends the attempt for good: `reason` is shown and only Close is left.
    fn fail(&mut self, reason: impl Into<String>) {
        self.passphrase.state = PassphraseState::Failed(reason.into());
        self.passphrase.notice = None;
    }

    /// Starts the helper for the identity at `index`, replacing the one that ran. A helper that cannot start is the
    /// dialog's error to show.
    fn start(&mut self, index: usize) {
        self.session = None;
        self.said = false;
        let Some(user) = self.passphrase.accounts.get(index).cloned() else {
            self.fail("That account cannot authenticate.");
            return;
        };
        self.passphrase.account = index;
        let started = self
            .helper
            .locate()
            .and_then(|path| HelperSession::spawn(&path, &user, &self.cookie));
        match started {
            Ok(session) => {
                self.session = Some(session);
                self.passphrase.state = PassphraseState::Waiting;
            }
            Err(error) => self.fail(error.to_string()),
        }
    }
}

impl std::fmt::Debug for PolkitDialog {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PolkitDialog")
            .field("passphrase", &self.passphrase)
            .field("failures", &self.failures)
            .finish_non_exhaustive()
    }
}

/// Fake helpers for the dialog's tests and the service's: scripts that speak the real helper's protocol
/// (the cookie on standard input, PAM events and answers line by line, `SUCCESS` or `FAILURE`). They run no PAM and
/// talk to no polkitd.
#[cfg(test)]
pub(crate) mod fake {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;

    use gnoblin_polkit_auth::{AuthIdentity, AuthRequest, current_uid, name_of};

    use super::HelperPath;

    /// A directory that is removed when the test ends, holding one fake helper.
    pub(crate) struct Fake(pub(crate) PathBuf);

    impl Fake {
        /// A helper whose script is `body`, with `@DIR@` replaced by the directory it lives in.
        pub(crate) fn new(name: &str, body: &str) -> Self {
            // Tests run in parallel in one process, so the directory is unique to this helper.
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let directory =
                std::env::temp_dir().join(format!("gnoblin-polkit-dialog-{name}-{}-{number}", std::process::id()));
            let _ = std::fs::remove_dir_all(&directory);
            std::fs::create_dir_all(&directory).expect("a scratch directory");
            let script = directory.join("polkit-agent-helper-1");
            let body = body.replace("@DIR@", &directory.display().to_string());
            std::fs::write(&script, format!("#!/bin/sh\n{body}\n")).expect("the script is written");
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("it is executable");
            Self(directory)
        }

        pub(crate) fn path(&self) -> HelperPath {
            HelperPath::fixed(self.0.join("polkit-agent-helper-1"))
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The uid and account name this process runs as, which `/etc/passwd` knows.
    pub(crate) fn me() -> (u32, String) {
        let uid = current_uid().expect("this process has a uid");
        (uid, name_of(uid).expect("and an account"))
    }

    /// The agent's payload for one authentication of `uid`, with the cookie `7-cookie`.
    pub(crate) fn request(uid: u32) -> AuthRequest {
        AuthRequest::new(
            "7-cookie".to_owned(),
            "org.freedesktop.policykit.exec".to_owned(),
            "Authentication is needed".to_owned(),
            String::new(),
            std::collections::BTreeMap::new(),
            vec![AuthIdentity::UnixUser { uid }],
        )
    }

    /// A helper that asks for a password and accepts `hunter2` for `user` with the cookie `7-cookie`.
    pub(crate) fn password_helper(user: &str) -> Fake {
        Fake::new(
            "password",
            &format!(
                r#"read cookie
printf 'PAM_PROMPT_ECHO_OFF Password: \n'
read password
if [ "$1" = {user} ] && [ "$cookie" = 7-cookie ] && [ "$password" = hunter2 ]; then
    printf 'SUCCESS\n'
    exit 0
fi
printf 'PAM_ERROR_MSG Authentication failure\n'
printf 'FAILURE\n'
exit 1"#
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use gnoblin_secret::SecretText;

    use super::fake::{Fake, me, password_helper, request};
    use super::*;

    /// Advances until `done` holds or the dialog ends, a few seconds at most.
    fn run_until(dialog: &mut PolkitDialog, mut done: impl FnMut(&mut PolkitDialog) -> bool) -> Option<PolkitOutcome> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let step = dialog.advance();
            if step.outcome.is_some() {
                return step.outcome;
            }
            if done(dialog) {
                return None;
            }
            assert!(Instant::now() < deadline, "the dialog did not get there: {dialog:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A dialog whose helper started, tolerating the kernel's "text file busy" for a script just written: a thread
    /// that forks in the test process between the write and the close holds a copy of the descriptor for a moment.
    fn dialog(uid: u32, helper: &Fake) -> PolkitDialog {
        for _ in 0..50 {
            let mut dialog = PolkitDialog::new(request(uid), helper.path());
            dialog.begin();
            if !dialog.failed() {
                return dialog;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the helper never started");
    }

    fn answer(dialog: &mut PolkitDialog, text: &str) {
        dialog.reply(PassphraseReply::Answer(SecretText::new(text)));
    }

    #[test]
    fn only_the_helpers_success_authenticates_and_names_the_identity() {
        let (uid, name) = me();
        let fake = password_helper(&name);
        let mut dialog = dialog(uid, &fake);
        assert_eq!(
            dialog.passphrase().state,
            PassphraseState::Waiting,
            "nothing is asked before PAM asks"
        );
        run_until(&mut dialog, PolkitDialog::is_asking_mut);
        assert!(
            matches!(&dialog.passphrase().state, PassphraseState::Asking { prompt, echo: false } if prompt.starts_with("Password:")),
            "the step shows PAM's own question, hidden as typed: {:?}",
            dialog.passphrase().state
        );
        answer(&mut dialog, "hunter2");
        assert_eq!(
            run_until(&mut dialog, |_| false),
            Some(PolkitOutcome::Authenticated {
                identity: format!("unix-user:{name}")
            })
        );
    }

    #[test]
    fn a_wrong_password_shows_the_helpers_message_and_asks_again() {
        let (uid, name) = me();
        let fake = password_helper(&name);
        let mut dialog = dialog(uid, &fake);
        run_until(&mut dialog, PolkitDialog::is_asking_mut);
        answer(&mut dialog, "nope");
        // The failure starts a new helper, which asks again, and the right password then succeeds.
        run_until(&mut dialog, |dialog| dialog.failures == 1 && dialog.is_asking());
        assert_eq!(
            dialog.passphrase().notice,
            Some(PassphraseNotice {
                text: "Authentication failure".to_owned(),
                error: true
            }),
            "the helper's own message"
        );
        answer(&mut dialog, "hunter2");
        assert!(matches!(
            run_until(&mut dialog, |_| false),
            Some(PolkitOutcome::Authenticated { .. })
        ));
    }

    #[test]
    fn too_many_failures_end_the_attempt() {
        let (uid, _) = me();
        let fake = Fake::new("always-fails", "read cookie\nprintf 'FAILURE\\n'\nexit 1");
        let mut dialog = dialog(uid, &fake);
        run_until(&mut dialog, |dialog| dialog.failed());
        assert_eq!(dialog.failures, MAX_FAILURES);
        assert!(!dialog.is_asking());
        answer(&mut dialog, "late");
        assert!(dialog.failed(), "a failed request only closes");
    }

    #[test]
    fn a_missing_helper_is_said_and_fails_closed() {
        let (uid, _) = me();
        let mut dialog = PolkitDialog::new(
            request(uid),
            HelperPath::fixed(PathBuf::from("/nonexistent/polkit-agent-helper-1")),
        );
        dialog.begin();
        assert!(dialog.failed(), "the dialog says it cannot authenticate");
        assert_eq!(dialog.advance().outcome, None, "nothing authenticated");
    }

    #[test]
    fn a_request_with_no_usable_account_fails_closed() {
        let request = AuthRequest::new(
            "c".to_owned(),
            "action".to_owned(),
            "message".to_owned(),
            String::new(),
            std::collections::BTreeMap::new(),
            vec![AuthIdentity::Other {
                kind: "unix-netgroup".to_owned(),
            }],
        );
        let mut dialog = PolkitDialog::new(request, HelperPath::fixed(PathBuf::from("/bin/true")));
        dialog.begin();
        assert!(dialog.failed());
    }

    #[test]
    fn cancel_kills_the_helper() {
        let (uid, _) = me();
        let fake = Fake::new(
            "hangs",
            "read cookie\necho $$ > @DIR@/pid\nprintf 'PAM_PROMPT_ECHO_OFF Password: \\n'\nexec sleep 60",
        );
        let mut dialog = dialog(uid, &fake);
        run_until(&mut dialog, PolkitDialog::is_asking_mut);
        let pid: u32 = std::fs::read_to_string(fake.0.join("pid"))
            .expect("the helper wrote its pid")
            .trim()
            .parse()
            .expect("a pid");
        assert!(Path::new(&format!("/proc/{pid}")).exists());
        dialog.cancel();
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "the helper is killed and reaped when the user cancels"
        );
    }

    #[test]
    fn nothing_the_dialog_formats_holds_the_password() {
        let (uid, name) = me();
        let fake = password_helper(&name);
        let mut dialog = dialog(uid, &fake);
        run_until(&mut dialog, PolkitDialog::is_asking_mut);
        answer(&mut dialog, "hunter2");
        let shown = format!("{dialog:?}");
        assert!(!shown.contains("hunter2"), "{shown}");
        let step = run_until(&mut dialog, |_| false);
        let shown = format!("{dialog:?} {step:?}");
        assert!(!shown.contains("hunter2"), "{shown}");
    }

    impl PolkitDialog {
        fn is_asking_mut(&mut self) -> bool {
            self.is_asking()
        }
    }
}
