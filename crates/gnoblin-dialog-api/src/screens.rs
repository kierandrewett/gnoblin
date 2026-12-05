//! What a dialog on screen is, apart from how it looks: the model it decides with, where the keyboard is, and what the user
//! typed. A provider's drawing code reads it and turns a pointer press into a [`DialogControl`]; the keys, the focus and the decision
//! are decided here, so every provider gets the same rules (Deny holds the first focus, Allow stays off until the arm delay has
//! passed, a typed passphrase never leaves the screen but as a [`PassphraseReply`]).

use gnoblin_portal_core::model::{
    Consent, ConsentDecision, ConsentInput, ConsentTarget, Dialog, Passphrase, PassphraseReply, PassphraseState,
    ScreenKey, Settled,
};
use gnoblin_secret::SecretText;
use gnoblin_types::Tick;
use zeroize::Zeroize;

/// The longest passphrase an entry holds, in characters.
pub const PASSPHRASE_LIMIT: usize = 1024;

/// What a pointer can press on a dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogControl {
    /// The consent dialog's Deny.
    Deny,
    /// The consent dialog's Allow.
    Allow,
    /// The passphrase dialog's Cancel.
    Cancel,
    /// The passphrase dialog's button that sends the entry (Unlock, Authenticate).
    Submit,
    /// One of the accounts a passphrase dialog offers.
    Account(usize),
}

/// What a key or a press did to the open screen.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DialogStep {
    /// The request ended.
    pub settled: Option<Settled>,
    /// The user answered a passphrase dialog without ending it.
    pub reply: Option<PassphraseReply>,
}

impl DialogStep {
    fn settled(settled: Settled) -> Self {
        Self {
            settled: Some(settled),
            reply: None,
        }
    }

    fn reply(reply: PassphraseReply) -> Self {
        Self {
            settled: None,
            reply: Some(reply),
        }
    }
}

/// The consent dialog on screen.
#[derive(Debug)]
pub struct ConsentScreen {
    consent: Consent,
    focus: ConsentTarget,
    pressed: Option<DialogControl>,
}

impl ConsentScreen {
    fn new(consent: Consent) -> Self {
        Self {
            consent,
            focus: ConsentTarget::Deny,
            pressed: None,
        }
    }

    /// The question.
    #[must_use]
    pub fn prompt(&self) -> &str {
        self.consent.prompt()
    }

    /// Who asks, as the dialog names them: the app id, or "an unidentified application" for a caller with none.
    #[must_use]
    pub fn requester(&self) -> &str {
        match self.consent.app_id() {
            "" => "an unidentified application",
            app_id => app_id,
        }
    }

    /// Whether Allow can be pressed now: the arm delay has passed.
    #[must_use]
    pub const fn armed(&self, now: Tick) -> bool {
        self.consent.armed(now)
    }

    /// The button the keyboard is on. Deny until the user moves it.
    #[must_use]
    pub const fn focus(&self) -> ConsentTarget {
        self.focus
    }

    /// The button a pointer holds down, if any.
    #[must_use]
    pub const fn pressed(&self) -> Option<DialogControl> {
        self.pressed
    }

    fn decided(decision: Option<ConsentDecision>) -> DialogStep {
        decision.map_or_else(DialogStep::default, |decision| {
            DialogStep::settled(Consent::grant(decision).map_or(Settled::Denied, Settled::Granted))
        })
    }

    /// The model's two steps for one deliberate press of `target`.
    fn click(&mut self, target: ConsentTarget, now: Tick) -> DialogStep {
        self.consent.input(ConsentInput::PointerPress { target }, now);
        Self::decided(self.consent.input(ConsentInput::PointerRelease { target }, now))
    }

    fn key(&mut self, key: ScreenKey, now: Tick) -> DialogStep {
        match key {
            ScreenKey::Escape => Self::decided(self.consent.input(ConsentInput::Escape, now)),
            // Allow takes the focus only once it can be pressed, so a key typed before the arm delay never lands on it.
            ScreenKey::Tab | ScreenKey::Up | ScreenKey::Down => {
                self.focus = match self.focus {
                    ConsentTarget::Deny if self.consent.armed(now) => ConsentTarget::Allow,
                    _ => ConsentTarget::Deny,
                };
                DialogStep::default()
            }
            ScreenKey::Enter | ScreenKey::Space => {
                if self.focus == ConsentTarget::Allow && !self.consent.armed(now) {
                    self.focus = ConsentTarget::Deny;
                }
                self.click(self.focus, now)
            }
            ScreenKey::Backspace | ScreenKey::Text(_) => DialogStep::default(),
        }
    }

    /// A press is only remembered: the model hears the press and the release together, on the release over the button
    /// that was pressed, so a press that slides off presses nothing.
    fn press(&mut self, target: Option<DialogControl>, now: Tick) {
        self.pressed = target.filter(|target| match target {
            DialogControl::Deny => true,
            DialogControl::Allow => self.consent.armed(now),
            DialogControl::Cancel | DialogControl::Submit | DialogControl::Account(_) => false,
        });
    }

    fn release(&mut self, target: Option<DialogControl>, now: Tick) -> DialogStep {
        let pressed = self.pressed.take();
        match (pressed, target) {
            (Some(DialogControl::Deny), Some(DialogControl::Deny)) => self.click(ConsentTarget::Deny, now),
            (Some(DialogControl::Allow), Some(DialogControl::Allow)) => self.click(ConsentTarget::Allow, now),
            _ => DialogStep::default(),
        }
    }
}

/// The text typed at a passphrase entry. Its buffer is made once, as large as the longest entry, so typing never moves the
/// text and leaves a copy behind, and it is overwritten when it is emptied or dropped.
struct PassphraseEntry(String);

impl PassphraseEntry {
    fn new() -> Self {
        Self(String::with_capacity(PASSPHRASE_LIMIT * 4))
    }

    fn len(&self) -> usize {
        self.0.chars().count()
    }

    fn push(&mut self, character: char) {
        if self.len() < PASSPHRASE_LIMIT {
            self.0.push(character);
        }
    }

    fn pop(&mut self) {
        let Some(character) = self.0.pop() else {
            return;
        };
        // `pop` leaves the character's bytes past the end of the text: write zeros over them. The buffer is large enough,
        // so nothing moves.
        let at = self.0.len();
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        bytes.extend(std::iter::repeat_n(0, character.len_utf8()));
        bytes.truncate(at);
        self.0 = String::from_utf8(bytes).unwrap_or_default();
    }

    fn wipe(&mut self) {
        self.0.zeroize();
    }

    /// The text as a secret of its own, and the entry emptied.
    fn take(&mut self) -> SecretText {
        let text = SecretText::new(self.0.as_str());
        self.wipe();
        text
    }
}

impl Drop for PassphraseEntry {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl std::fmt::Debug for PassphraseEntry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("PassphraseEntry(<redacted>)")
    }
}

/// The passphrase dialog on screen.
#[derive(Debug)]
pub struct PassphraseScreen {
    passphrase: Passphrase,
    typed: PassphraseEntry,
    pressed: Option<DialogControl>,
}

impl PassphraseScreen {
    fn new(passphrase: Passphrase) -> Self {
        Self {
            passphrase,
            typed: PassphraseEntry::new(),
            pressed: None,
        }
    }

    /// The dialog as the owner last sent it.
    #[must_use]
    pub const fn passphrase(&self) -> &Passphrase {
        &self.passphrase
    }

    /// How many characters the entry holds, for a screen that shows a dot for each.
    #[must_use]
    pub fn typed_len(&self) -> usize {
        self.typed.len()
    }

    /// The entry's text, when the step says it may be shown (a user name, a token): `None` for a password.
    #[must_use]
    pub fn echoed(&self) -> Option<&str> {
        match &self.passphrase.state {
            PassphraseState::Asking { echo: true, .. } => Some(self.typed.0.as_str()),
            _ => None,
        }
    }

    /// The button a pointer holds down, if any.
    #[must_use]
    pub const fn pressed(&self) -> Option<DialogControl> {
        self.pressed
    }

    fn wipe(&mut self) {
        self.typed.wipe();
    }

    /// The owner sent the next step: what was typed for the last one goes.
    fn update(&mut self, passphrase: Passphrase) {
        self.passphrase = passphrase;
        self.wipe();
    }

    fn submit(&mut self) -> DialogStep {
        if !self.passphrase.asking() || self.typed.len() == 0 {
            return DialogStep::default();
        }
        let answer = self.typed.take();
        // The dialog waits for the owner's next step; nothing is typed into this one meanwhile.
        self.passphrase.state = PassphraseState::Waiting;
        DialogStep::reply(PassphraseReply::Answer(answer))
    }

    fn choose(&mut self, account: usize) -> DialogStep {
        if account >= self.passphrase.accounts.len() || account == self.passphrase.account {
            return DialogStep::default();
        }
        self.passphrase.account = account;
        self.passphrase.state = PassphraseState::Waiting;
        self.passphrase.notice = None;
        self.wipe();
        DialogStep::reply(PassphraseReply::Account(account))
    }

    fn key(&mut self, key: ScreenKey) -> DialogStep {
        match key {
            ScreenKey::Escape => DialogStep::settled(Settled::Cancelled),
            ScreenKey::Enter => {
                if matches!(self.passphrase.state, PassphraseState::Failed(_)) {
                    return DialogStep::settled(Settled::Cancelled);
                }
                self.submit()
            }
            ScreenKey::Backspace => {
                if self.passphrase.asking() {
                    self.typed.pop();
                }
                DialogStep::default()
            }
            // An account list moves with the arrow keys, which starts the check again for the account chosen.
            ScreenKey::Up if self.passphrase.accounts.len() > 1 => {
                self.choose(self.passphrase.account.saturating_sub(1))
            }
            ScreenKey::Down if self.passphrase.accounts.len() > 1 => self.choose(self.passphrase.account + 1),
            // Space comes in as the character it types.
            ScreenKey::Tab | ScreenKey::Up | ScreenKey::Down | ScreenKey::Space => DialogStep::default(),
            ScreenKey::Text(character) => {
                if self.passphrase.asking() && !character.is_control() {
                    self.typed.push(character);
                }
                DialogStep::default()
            }
        }
    }

    fn press(&mut self, target: Option<DialogControl>) {
        self.pressed = target.filter(|target| {
            matches!(
                target,
                DialogControl::Cancel | DialogControl::Submit | DialogControl::Account(_)
            )
        });
    }

    fn release(&mut self, target: Option<DialogControl>) -> DialogStep {
        let pressed = self.pressed.take();
        if pressed.is_none() || pressed != target {
            return DialogStep::default();
        }
        match target {
            Some(DialogControl::Cancel) => DialogStep::settled(Settled::Cancelled),
            Some(DialogControl::Submit) if matches!(self.passphrase.state, PassphraseState::Failed(_)) => {
                DialogStep::settled(Settled::Cancelled)
            }
            Some(DialogControl::Submit) => self.submit(),
            Some(DialogControl::Account(account)) => self.choose(account),
            Some(DialogControl::Deny | DialogControl::Allow) | None => DialogStep::default(),
        }
    }
}

/// A dialog on screen.
#[derive(Debug)]
pub enum DialogScreen {
    /// A consent dialog.
    Consent(ConsentScreen),
    /// A passphrase dialog.
    Passphrase(PassphraseScreen),
}

impl DialogScreen {
    /// The screen for `dialog`, or `None` for a dialog no screen here shows (the file and app choosers).
    #[must_use]
    pub fn new(dialog: Dialog) -> Option<Self> {
        match dialog {
            Dialog::Consent(consent) => Some(Self::Consent(ConsentScreen::new(consent))),
            Dialog::Passphrase(passphrase) => Some(Self::Passphrase(PassphraseScreen::new(passphrase))),
            Dialog::Files(_) | Dialog::App(_) => None,
        }
    }

    /// A key, as the dialog takes it.
    pub fn key(&mut self, key: ScreenKey, now: Tick) -> DialogStep {
        match self {
            Self::Consent(screen) => screen.key(key, now),
            Self::Passphrase(screen) => screen.key(key),
        }
    }

    /// A pointer press on `target`, or on nothing that can be pressed.
    pub fn press(&mut self, target: Option<DialogControl>, now: Tick) {
        match self {
            Self::Consent(screen) => screen.press(target, now),
            Self::Passphrase(screen) => screen.press(target),
        }
    }

    /// A pointer release on `target`: a press and a release on one button press it.
    pub fn release(&mut self, target: Option<DialogControl>, now: Tick) -> DialogStep {
        match self {
            Self::Consent(screen) => screen.release(target, now),
            Self::Passphrase(screen) => screen.release(target),
        }
    }

    /// The owner sent a passphrase dialog's next step. `false` for a screen that is not a passphrase dialog.
    pub fn update(&mut self, passphrase: Passphrase) -> bool {
        match self {
            Self::Passphrase(screen) => {
                screen.update(passphrase);
                true
            }
            Self::Consent(_) => false,
        }
    }

    /// Whether the screen has an entry, so the owner sends it the text each key types.
    #[must_use]
    pub const fn takes_text(&self) -> bool {
        matches!(self, Self::Passphrase(_))
    }
}

#[cfg(test)]
mod tests {
    use gnoblin_portal_core::model::{ARM_DELAY_MS, PassphraseKind};

    use super::*;

    fn consent() -> DialogScreen {
        DialogScreen::new(Dialog::Consent(Consent::open("org.example.App", "Share?", Tick::ZERO))).expect("a screen")
    }

    fn keys(screen: &mut DialogScreen, keys: &[ScreenKey], at: u64) -> Option<Settled> {
        let mut settled = None;
        for key in keys {
            settled = settled.or(screen.key(*key, Tick::new(at)).settled);
        }
        settled
    }

    #[test]
    fn deny_holds_the_first_focus_and_allow_only_takes_it_once_armed() {
        assert_eq!(keys(&mut consent(), &[ScreenKey::Enter], 1_000), Some(Settled::Denied));
        assert_eq!(
            keys(&mut consent(), &[ScreenKey::Tab, ScreenKey::Enter], ARM_DELAY_MS - 1),
            Some(Settled::Denied),
            "before the arm delay Tab leaves the focus on Deny"
        );
        assert!(matches!(
            keys(&mut consent(), &[ScreenKey::Tab, ScreenKey::Enter], ARM_DELAY_MS),
            Some(Settled::Granted(_))
        ));
        assert_eq!(
            keys(&mut consent(), &[ScreenKey::Tab], 1_000),
            None,
            "Tab only moves the focus"
        );
        assert_eq!(keys(&mut consent(), &[ScreenKey::Escape], 0), Some(Settled::Denied));
    }

    #[test]
    fn allow_needs_a_press_and_a_release_on_it_after_the_arm_delay() {
        let mut screen = consent();
        screen.press(Some(DialogControl::Allow), Tick::new(1));
        assert_eq!(
            screen
                .release(Some(DialogControl::Allow), Tick::new(ARM_DELAY_MS))
                .settled,
            None
        );
        screen.press(Some(DialogControl::Allow), Tick::new(ARM_DELAY_MS));
        assert_eq!(
            screen
                .release(Some(DialogControl::Deny), Tick::new(ARM_DELAY_MS))
                .settled,
            None
        );
        screen.press(Some(DialogControl::Allow), Tick::new(ARM_DELAY_MS));
        assert!(matches!(
            screen
                .release(Some(DialogControl::Allow), Tick::new(ARM_DELAY_MS))
                .settled,
            Some(Settled::Granted(_))
        ));
    }

    fn authentication(state: PassphraseState) -> Passphrase {
        Passphrase {
            kind: PassphraseKind::Authentication,
            title: String::new(),
            message: "Install?".to_owned(),
            requester: "pkexec".to_owned(),
            action: "org.example.install".to_owned(),
            accounts: vec!["alice".to_owned(), "root".to_owned()],
            account: 0,
            state,
            notice: None,
        }
    }

    fn asking() -> PassphraseState {
        PassphraseState::Asking {
            prompt: "Password:".to_owned(),
            echo: false,
        }
    }

    fn typed(screen: &mut DialogScreen, text: &str) {
        for character in text.chars() {
            screen.key(ScreenKey::Text(character), Tick::ZERO);
        }
    }

    #[test]
    fn a_typed_passphrase_leaves_only_as_the_answer_and_the_entry_is_then_empty() {
        let mut screen = DialogScreen::new(Dialog::Passphrase(authentication(asking()))).expect("a screen");
        typed(&mut screen, "hunter2");
        screen.key(ScreenKey::Backspace, Tick::ZERO);
        let DialogScreen::Passphrase(entry) = &screen else {
            unreachable!()
        };
        assert_eq!(entry.typed_len(), 6);
        assert_eq!(entry.echoed(), None, "a password is never shown");
        let step = screen.key(ScreenKey::Enter, Tick::ZERO);
        assert_eq!(step.reply, Some(PassphraseReply::Answer(SecretText::new("hunter"))));
        let DialogScreen::Passphrase(entry) = &screen else {
            unreachable!()
        };
        assert_eq!(entry.typed_len(), 0);
        assert_eq!(entry.passphrase().state, PassphraseState::Waiting);
        // Waiting, the entry takes nothing and Enter sends nothing.
        typed(&mut screen, "x");
        assert_eq!(screen.key(ScreenKey::Enter, Tick::ZERO), DialogStep::default());
    }

    #[test]
    fn the_next_step_wipes_the_entry_and_an_account_choice_is_a_reply() {
        let mut screen = DialogScreen::new(Dialog::Passphrase(authentication(asking()))).expect("a screen");
        typed(&mut screen, "abc");
        assert!(screen.update(authentication(asking())));
        let DialogScreen::Passphrase(entry) = &screen else {
            unreachable!()
        };
        assert_eq!(entry.typed_len(), 0);
        assert_eq!(
            screen.key(ScreenKey::Down, Tick::ZERO).reply,
            Some(PassphraseReply::Account(1))
        );
        assert_eq!(
            screen.key(ScreenKey::Down, Tick::ZERO),
            DialogStep::default(),
            "past the last account"
        );
        assert_eq!(
            screen.key(ScreenKey::Escape, Tick::ZERO).settled,
            Some(Settled::Cancelled)
        );
    }

    #[test]
    fn a_failed_request_only_closes() {
        let mut screen = DialogScreen::new(Dialog::Passphrase(authentication(PassphraseState::Failed(
            "Too many failed attempts.".to_owned(),
        ))))
        .expect("a screen");
        typed(&mut screen, "abc");
        let DialogScreen::Passphrase(entry) = &screen else {
            unreachable!()
        };
        assert_eq!(entry.typed_len(), 0);
        assert_eq!(
            screen.key(ScreenKey::Enter, Tick::ZERO).settled,
            Some(Settled::Cancelled)
        );
    }
}
