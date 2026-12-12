//! The compositor's own passphrase and polkit prompts, and what each one ended in.
//!
//! A plugin may serve the keyring's prompt when it claims the `prompt.secret` slot. This service serves the request when
//! none does, so a session with no plugin, a crashed runtime or a script that never claimed the slot can still unlock the
//! keyring, provided a dialog provider is there to draw the prompt. The same service runs the polkit authentication for
//! `auth.polkit`, which no plugin may claim: the compositor runs polkit's helper ([`super::polkit`]) and decides itself.
//! The request layer decides when a request is the compositor's own ([`super::requests`]): it holds the request and its
//! deadline, and this module only asks the user and reports how they ended it.
//!
//! Gnoblin draws no UI. Each prompt is a passphrase dialog ([`gnoblin_portal_core::model::Passphrase`]) shown by the dialog
//! provider (the bundled `system-dialogs` plugin) through the portal service ([`PortalService::submit_passphrase`]); a polkit
//! request sends the provider each step PAM takes. [`SecretService`] never touches a socket or the screen. Its entry points
//! return the [`SecretAction`]s the dispatcher turns into an answer or a decline on the request.
//!
//! # What a script cannot do to it
//!
//! - The dialog is the provider's frame, which the compositor shows as its own modal: above every window, layer and plugin
//!   node, so no script can draw over it, and marked secure so a screen capture leaves it out.
//! - While it stands, every key and button goes to it and to no client (modal routing), so nothing but the compositor and the
//!   provider sees the passphrase. The modal's events are overwritten once routed, and nothing here logs more than a request id.
//! - The passphrase is a [`gnoblin_secret::SecretText`] from the provider's reply to the answer.
//!
//! # Failure modes
//!
//! - No provider is registered: the prompt is declined at once (the keyring stays locked, polkit unauthenticated).
//! - The provider's host hangs: the dialog is never answered, and the request layer declines it at its deadline.
//! - Several prompts at once: the provider queues them, and the next one opens when the one on screen ends.
//! - The request ends while its dialog is open (deadline, requester gone): [`SecretService::close`] takes the dialog
//!   down without an answer, and a polkit request's helper is killed with it.
//! - The session locks: every prompt is declined, as the consent dialogs are refused `locked`, and a prompt
//!   that arrives while locked is declined at once.

use std::collections::BTreeMap;

use gnoblin_polkit_auth::AuthRequest;
use gnoblin_portal_core::model::{Passphrase, PassphraseReply};
use gnoblin_secret::SecretText;
use gnoblin_types::{RequestId, Tick};

use super::polkit::{HelperPath, PolkitDialog, PolkitOutcome};
use super::portal::{PassphraseEvent, PortalService};
use super::requests::SecretPrompt;
use crate::log;

/// How long a prompt's dialog may stay open, in milliseconds. The request layer's own deadline is shorter and ends the request
/// first; this only bounds a dialog nobody ends.
const DIALOG_TIMEOUT_MS: u64 = 10 * 60 * 1000;

/// How the user ended a prompt, for the dispatcher to finish the request with.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SecretAction {
    /// The user confirmed with this passphrase.
    Answer {
        /// The request the passphrase answers.
        request: RequestId,
        /// The passphrase, wiped when it drops.
        secret: SecretText,
    },
    /// polkit's helper said the user authenticated as this identity (`unix-user:alice`). The helper has already told
    /// polkitd; the answer lets the agent end its `BeginAuthentication`.
    Authenticated {
        /// The request that was authenticated.
        request: RequestId,
        /// Who authenticated, as polkit writes an identity.
        identity: String,
    },
    /// The user declined, or the dialog could not be shown.
    Decline(RequestId),
}

/// One prompt the provider shows.
enum PassphrasePrompt {
    /// The keyring's: one answer ends it.
    Keyring,
    /// polkit's: the helper decides, and may ask again.
    Polkit(Box<PolkitDialog>),
}

/// The compositor's own passphrase and polkit prompts.
pub(crate) struct SecretService {
    now: Tick,
    prompts: BTreeMap<RequestId, PassphrasePrompt>,
    locked: bool,
    /// Where polkit's helper is, for the polkit prompts.
    helper: HelperPath,
}

impl SecretService {
    /// A service with no prompt open.
    pub(crate) fn new() -> Self {
        Self {
            now: Tick::ZERO,
            prompts: BTreeMap::new(),
            locked: false,
            helper: HelperPath::default(),
        }
    }

    /// Runs polkit's helper from `helper` instead of looking for it.
    pub(crate) fn with_helper(mut self, helper: HelperPath) -> Self {
        self.helper = helper;
        self
    }

    /// Whether a prompt is held.
    #[cfg(test)]
    pub(crate) fn is_open(&self) -> bool {
        !self.prompts.is_empty()
    }

    /// Whether a prompt is held. A polkit prompt is read by polling: the helper's steps arrive on a pipe the dispatcher
    /// looks at when it pumps, so a held prompt keeps the dispatcher pumping.
    pub(crate) fn wants_poll(&self) -> bool {
        !self.prompts.is_empty()
    }

    /// The clock moved: a dialog submitted now counts its time from here.
    pub(crate) fn tick(&mut self, now: Tick) {
        self.now = now;
    }

    /// Asks the keyring's passphrase for `request`.
    pub(crate) fn open(
        &mut self,
        request: RequestId,
        prompt: SecretPrompt,
        portal: &mut PortalService,
    ) -> Vec<SecretAction> {
        let dialog = Passphrase::keyring(prompt.title, prompt.message, prompt.subject);
        self.show(request, dialog, PassphrasePrompt::Keyring, portal)
    }

    /// Asks the user to authenticate the polkit request `request`.
    pub(crate) fn open_polkit(
        &mut self,
        request: RequestId,
        auth: AuthRequest,
        portal: &mut PortalService,
    ) -> Vec<SecretAction> {
        let dialog = PolkitDialog::new(auth, self.helper.clone());
        let passphrase = dialog.passphrase().clone();
        let actions = self.show(request, passphrase, PassphrasePrompt::Polkit(Box::new(dialog)), portal);
        // The helper starts only once the dialog can be shown: a declined prompt never runs one.
        if let Some(PassphrasePrompt::Polkit(dialog)) = self.prompts.get_mut(&request) {
            dialog.begin();
            let _ = portal.update_passphrase(request.get(), dialog.passphrase().clone());
        }
        actions
    }

    fn show(
        &mut self,
        request: RequestId,
        dialog: Passphrase,
        prompt: PassphrasePrompt,
        portal: &mut PortalService,
    ) -> Vec<SecretAction> {
        if self.locked {
            return vec![SecretAction::Decline(request)];
        }
        match portal.submit_passphrase(request.get(), dialog, DIALOG_TIMEOUT_MS, self.now) {
            Ok(()) => {
                log::debug!(
                    area = "secret",
                    request = request.get(),
                    "the dialog provider took a prompt"
                );
                self.prompts.insert(request, prompt);
                Vec::new()
            }
            Err(error) => {
                log::warn!(
                    area = "secret",
                    request = request.get(),
                    error = error.as_str(),
                    "no dialog can ask; the prompt is declined"
                );
                vec![SecretAction::Decline(request)]
            }
        }
    }

    /// The request ended without the user: its deadline passed or its host left. The dialog is taken down without an answer,
    /// and a polkit request's helper is killed.
    pub(crate) fn close(&mut self, request: RequestId, portal: &mut PortalService) {
        if let Some(mut prompt) = self.prompts.remove(&request) {
            if let PassphrasePrompt::Polkit(dialog) = &mut prompt {
                dialog.cancel();
            }
            portal.close_passphrase(request.get());
        }
    }

    /// The session lock changed. Locking declines every prompt, because the lock cover owns the output.
    pub(crate) fn set_locked(&mut self, locked: bool, portal: &mut PortalService) -> Vec<SecretAction> {
        self.locked = locked;
        if !locked {
            return Vec::new();
        }
        let requests: Vec<RequestId> = self.prompts.keys().copied().collect();
        requests
            .into_iter()
            .map(|request| {
                self.close(request, portal);
                SecretAction::Decline(request)
            })
            .collect()
    }

    /// Takes what the user did in the dialogs and what polkit's helpers said, and says how prompts ended.
    pub(crate) fn pump(&mut self, portal: &mut PortalService) -> Vec<SecretAction> {
        let mut actions = Vec::new();
        for event in portal.take_passphrase() {
            match event {
                PassphraseEvent::Reply(id, reply) => {
                    let request = RequestId::new(id);
                    match (self.prompts.get_mut(&request), reply) {
                        (Some(PassphrasePrompt::Keyring), PassphraseReply::Answer(secret)) => {
                            self.prompts.remove(&request);
                            portal.close_passphrase(id);
                            actions.push(SecretAction::Answer { request, secret });
                        }
                        (Some(PassphrasePrompt::Polkit(dialog)), reply) => dialog.reply(reply),
                        (Some(PassphrasePrompt::Keyring), PassphraseReply::Account(_)) | (None, _) => {}
                    }
                }
                // Cancelled by the user, timed out, locked, or the provider went away: never an answer.
                PassphraseEvent::Ended(id, _) => {
                    let request = RequestId::new(id);
                    if let Some(mut prompt) = self.prompts.remove(&request) {
                        if let PassphrasePrompt::Polkit(dialog) = &mut prompt {
                            dialog.cancel();
                        }
                        actions.push(SecretAction::Decline(request));
                    }
                }
            }
        }
        let mut ended = Vec::new();
        for (request, prompt) in &mut self.prompts {
            let PassphrasePrompt::Polkit(dialog) = prompt else {
                continue;
            };
            let step = dialog.advance();
            if step.changed {
                let _ = portal.update_passphrase(request.get(), dialog.passphrase().clone());
            }
            if let Some(PolkitOutcome::Authenticated { identity }) = step.outcome {
                ended.push(SecretAction::Authenticated {
                    request: *request,
                    identity,
                });
            }
        }
        for action in &ended {
            if let SecretAction::Authenticated { request, .. } = action {
                self.prompts.remove(request);
                portal.close_passphrase(request.get());
            }
        }
        actions.extend(ended);
        for action in &actions {
            let request = match action {
                SecretAction::Answer { request, .. }
                | SecretAction::Authenticated { request, .. }
                | SecretAction::Decline(request) => request,
            };
            log::debug!(area = "secret", request = request.get(), "a prompt ended");
        }
        actions
    }
}

#[cfg(test)]
mod tests {
    use gnoblin_dialog_api::testing;
    use gnoblin_types::{ClientId, KeyState, OutputId, Rect};
    use gnoblin_wayland::ModalEvent;

    use super::*;

    const FIRST: RequestId = RequestId::new(1);
    const SECOND: RequestId = RequestId::new(2);

    fn prompt(subject: &str) -> SecretPrompt {
        SecretPrompt {
            title: "Unlock the keyring".to_owned(),
            message: "Enter your passphrase".to_owned(),
            subject: subject.to_owned(),
        }
    }

    /// A portal service over the plain test dialogs, called directly.
    fn portal() -> PortalService {
        PortalService::with_ui(Box::new(testing::plain(1280, 720)))
    }

    fn output() -> Option<(OutputId, Rect)> {
        Some((OutputId::new(1), Rect::new(0, 0, 1280, 720)))
    }

    fn key(code: u32) -> ModalEvent {
        ModalEvent::Key {
            keycode: code,
            state: KeyState::Pressed,
        }
    }

    /// Routes `events` through the modal, as the dispatcher does, then lets the service see what happened.
    fn pump(service: &mut SecretService, portal: &mut PortalService, events: &mut [ModalEvent]) -> Vec<SecretAction> {
        let _ = portal.pump(output(), false, events);
        service.pump(portal)
    }

    fn type_text(service: &mut SecretService, portal: &mut PortalService, text: &str) -> Vec<SecretAction> {
        let mut events: Vec<ModalEvent> = text.chars().map(|character| ModalEvent::Text { character }).collect();
        events.push(key(28));
        pump(service, portal, &mut events)
    }

    #[test]
    fn typing_and_enter_answers_the_request_with_the_passphrase() {
        let (mut service, mut portal) = (SecretService::new(), portal());
        assert!(service.open(FIRST, prompt("keyring"), &mut portal).is_empty());
        assert!(service.is_open());
        let actions = type_text(&mut service, &mut portal, "correct horse");
        assert_eq!(
            actions,
            vec![SecretAction::Answer {
                request: FIRST,
                secret: SecretText::new("correct horse"),
            }]
        );
        assert!(!service.is_open(), "the prompt is gone once answered");
        assert!(
            matches!(portal.pump(output(), false, &mut []).modal, Some(None)),
            "the dialog is taken down"
        );
    }

    #[test]
    fn escape_declines_and_an_empty_enter_answers_nothing() {
        let (mut service, mut portal) = (SecretService::new(), portal());
        service.open(FIRST, prompt("keyring"), &mut portal);
        assert!(
            pump(&mut service, &mut portal, &mut [key(28)]).is_empty(),
            "nothing typed, nothing answered"
        );
        assert!(service.is_open());
        let actions = pump(
            &mut service,
            &mut portal,
            &mut [ModalEvent::Text { character: 'x' }, key(1)],
        );
        assert_eq!(actions, vec![SecretAction::Decline(FIRST)]);
        assert!(!service.is_open());
    }

    #[test]
    fn the_modal_takes_text_and_the_typed_characters_do_not_outlive_the_pump() {
        let (mut service, mut portal) = (SecretService::new(), portal());
        service.open(FIRST, prompt("keyring"), &mut portal);
        let modal = portal
            .pump(output(), false, &mut [])
            .modal
            .expect("the dialog is shown")
            .expect("as a modal");
        assert!(
            modal.takes_text(),
            "the dialog has an entry, so the compositor sends it text"
        );
        assert!(modal.overlay().is_secure(), "a capture leaves the dialog out");
        let mut events = vec![
            ModalEvent::Text { character: 'a' },
            key(57),
            ModalEvent::Text { character: ' ' },
            ModalEvent::Text { character: 'b' },
            key(28),
        ];
        let actions = pump(&mut service, &mut portal, &mut events);
        assert_eq!(
            actions,
            vec![SecretAction::Answer {
                request: FIRST,
                secret: SecretText::new("a b"),
            }],
            "the space is typed once, from its character"
        );
        assert!(
            events.iter().all(|event| !matches!(event, ModalEvent::Text { .. })),
            "the typed characters do not outlive the pump"
        );
    }

    #[test]
    fn a_consent_dialog_takes_no_text() {
        let mut portal = portal();
        let request = gnoblin_client::wire::PortalRequest {
            interface: "Screenshot".to_owned(),
            caller: gnoblin_client::wire::VerifiedCaller::new(0, "org.example.App"),
            prompt: "Share?".to_owned(),
            timeout_ms: 30_000,
            options: gnoblin_model::Fields::default(),
            parent_window: String::new(),
        };
        portal
            .submit(ClientId::new(1), 1, &request, Tick::ZERO)
            .expect("admitted");
        let modal = portal.pump(output(), false, &mut []).modal.flatten().expect("shown");
        assert!(!modal.takes_text());
    }

    #[test]
    fn prompts_queue_behind_the_one_on_screen() {
        let (mut service, mut portal) = (SecretService::new(), portal());
        service.open(FIRST, prompt("one"), &mut portal);
        service.open(SECOND, prompt("two"), &mut portal);
        let first = type_text(&mut service, &mut portal, "a");
        assert!(matches!(first.as_slice(), [SecretAction::Answer { request, .. }] if *request == FIRST));
        assert!(service.is_open(), "the second prompt is held");
        let second = type_text(&mut service, &mut portal, "b");
        assert!(
            matches!(second.as_slice(), [SecretAction::Answer { request, secret }] if *request == SECOND && secret.expose() == "b"),
            "{second:?}"
        );
    }

    #[test]
    fn a_request_that_ended_elsewhere_takes_its_dialog_down_and_the_next_starts_empty() {
        let (mut service, mut portal) = (SecretService::new(), portal());
        service.open(FIRST, prompt("one"), &mut portal);
        service.open(SECOND, prompt("two"), &mut portal);
        let _ = pump(&mut service, &mut portal, &mut [ModalEvent::Text { character: 's' }]);
        service.close(FIRST, &mut portal);
        assert!(service.is_open(), "the queued prompt is still held");
        assert!(
            pump(&mut service, &mut portal, &mut [key(28)]).is_empty(),
            "and it starts with an empty entry"
        );
        service.close(SECOND, &mut portal);
        assert!(!service.is_open());
        assert!(
            service.pump(&mut portal).is_empty(),
            "a closed prompt is never answered"
        );
    }

    #[test]
    fn locking_declines_every_prompt_and_a_locked_session_declines_new_ones() {
        let (mut service, mut portal) = (SecretService::new(), portal());
        service.open(FIRST, prompt("one"), &mut portal);
        service.open(SECOND, prompt("two"), &mut portal);
        assert_eq!(
            service.set_locked(true, &mut portal),
            vec![SecretAction::Decline(FIRST), SecretAction::Decline(SECOND)]
        );
        assert_eq!(
            service.open(RequestId::new(3), prompt("late"), &mut portal),
            vec![SecretAction::Decline(RequestId::new(3))]
        );
        assert!(service.set_locked(false, &mut portal).is_empty());
        assert!(service.open(RequestId::new(4), prompt("again"), &mut portal).is_empty());
    }

    #[test]
    fn with_no_provider_every_prompt_is_declined_at_once() {
        let mut service = SecretService::new();
        let mut portal = PortalService::with_ui(Box::new(crate::portal::NoUi));
        assert_eq!(
            service.open(FIRST, prompt("keyring"), &mut portal),
            vec![SecretAction::Decline(FIRST)],
            "the keyring stays locked"
        );
        let (uid, _) = super::super::polkit::fake::me();
        assert_eq!(
            service.open_polkit(SECOND, super::super::polkit::fake::request(uid), &mut portal),
            vec![SecretAction::Decline(SECOND)],
            "polkit stays unauthenticated"
        );
        assert!(!service.is_open());
    }

    #[test]
    fn with_a_hung_provider_nothing_is_answered_and_the_request_layer_declines_it() {
        let slots = crate::providers::ProviderSlots::new();
        let jobs = std::sync::Arc::new(std::sync::Mutex::new(Vec::<crate::providers::UiJob>::new()));
        let kept = std::sync::Arc::clone(&jobs);
        let host: crate::providers::UiHost = std::sync::Arc::new(move |job| {
            kept.lock().expect("unpoisoned").push(job);
            true
        });
        slots
            .set_ui(host, || Box::new(testing::plain(1280, 720)))
            .expect("free");
        let mut portal = PortalService::with_ui(Box::new(slots.ui_handle()));
        let mut service = SecretService::new().with_helper(HelperPath::fixed(std::path::PathBuf::from(
            "/nonexistent/polkit-agent-helper-1",
        )));
        let (uid, _) = super::super::polkit::fake::me();
        assert!(service.open(FIRST, prompt("keyring"), &mut portal).is_empty());
        assert!(
            service
                .open_polkit(SECOND, super::super::polkit::fake::request(uid), &mut portal)
                .is_empty()
        );
        let mut typed: Vec<ModalEvent> = "pw".chars().map(|character| ModalEvent::Text { character }).collect();
        typed.push(key(28));
        let started = std::time::Instant::now();
        for _ in 0..5 {
            assert!(
                pump(&mut service, &mut portal, &mut typed).is_empty(),
                "no answer, no authentication"
            );
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "no call waited for the host"
        );
        // The request layer's deadline ends both: nothing was granted.
        service.close(FIRST, &mut portal);
        service.close(SECOND, &mut portal);
        assert!(!service.is_open());
        let _ = portal.tick(Tick::new(DIALOG_TIMEOUT_MS * 2));
        assert!(service.pump(&mut portal).is_empty());
    }

    #[test]
    fn nothing_logged_or_shown_in_debug_holds_the_passphrase() {
        let logged = gnoblin_log::event::capture::logged(|| {
            let (mut service, mut portal) = (SecretService::new(), portal());
            service.open(FIRST, prompt("keyring"), &mut portal);
            let actions = type_text(&mut service, &mut portal, "swordfish");
            assert_eq!(actions.len(), 1, "the prompt was answered");
            let shown = format!("{actions:?}");
            assert!(!shown.contains("swordfish"), "{shown}");
        });
        for line in &logged {
            let shown = format!("{} {} {}", line.component, line.message, line.fields_line());
            assert!(!shown.contains("swordfish"), "{shown}");
        }
        let event = format!("{:?}", ModalEvent::Text { character: 's' });
        assert!(!event.contains("'s'"), "{event}");
    }

    /// Clicks the plain test dialog's right or left button.
    fn click(service: &mut SecretService, portal: &mut PortalService, right: bool) -> Vec<SecretAction> {
        let (width, height) = (testing::WIDTH as f64, testing::HEIGHT as f64);
        // The plain dialog sits centred on the 1280 by 720 output.
        let (left, top) = ((1280.0 - width) / 2.0, (720.0 - height) / 2.0);
        let x = left + if right { width * 0.75 } else { width * 0.25 };
        let y = top + height - 10.0;
        let mut events = [
            ModalEvent::PointerButton {
                x,
                y,
                button: 0x110,
                state: KeyState::Pressed,
            },
            ModalEvent::PointerButton {
                x,
                y,
                button: 0x110,
                state: KeyState::Released,
            },
        ];
        pump(service, portal, &mut events)
    }

    #[test]
    fn clicking_the_buttons_answers_or_declines() {
        let (mut service, mut portal) = (SecretService::new(), portal());
        service.open(FIRST, prompt("keyring"), &mut portal);
        let _ = pump(&mut service, &mut portal, &mut [ModalEvent::Text { character: 'p' }]);
        let actions = click(&mut service, &mut portal, true);
        assert!(
            matches!(actions.as_slice(), [SecretAction::Answer { secret, .. }] if secret.expose() == "p"),
            "{actions:?}"
        );
        service.open(SECOND, prompt("keyring"), &mut portal);
        let _ = pump(&mut service, &mut portal, &mut []);
        assert_eq!(
            click(&mut service, &mut portal, false),
            vec![SecretAction::Decline(SECOND)]
        );
    }

    // --- polkit authentication ------------------------------------------------------------------------------------

    /// Pumps until `ready` holds or a prompt ended, and returns how prompts ended, ten seconds at most.
    #[track_caller]
    fn pump_for(
        service: &mut SecretService,
        portal: &mut PortalService,
        mut ready: impl FnMut(&SecretService) -> bool,
    ) -> Vec<SecretAction> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut actions = Vec::new();
        while actions.is_empty() && !ready(service) {
            actions.extend(pump(service, portal, &mut []));
            assert!(std::time::Instant::now() < deadline, "the dialog did not get there");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        actions
    }

    fn asking(service: &SecretService) -> bool {
        matches!(service.prompts.get(&FIRST), Some(PassphrasePrompt::Polkit(dialog)) if dialog.is_asking())
    }

    /// A polkit prompt for this process's own account, behind the fake helper that accepts `hunter2`.
    fn polkit_open() -> (SecretService, PortalService, super::super::polkit::fake::Fake, String) {
        let (uid, name) = super::super::polkit::fake::me();
        let helper = super::super::polkit::fake::password_helper(&name);
        let mut service = SecretService::new().with_helper(helper.path());
        let mut portal = portal();
        assert!(
            service
                .open_polkit(FIRST, super::super::polkit::fake::request(uid), &mut portal)
                .is_empty()
        );
        (service, portal, helper, name)
    }

    #[test]
    fn a_polkit_prompt_authenticates_only_on_the_helpers_success_and_asks_again_after_a_wrong_one() {
        let (mut service, mut portal, _helper, name) = polkit_open();
        assert!(pump_for(&mut service, &mut portal, asking).is_empty());
        assert!(
            type_text(&mut service, &mut portal, "nope").is_empty(),
            "a password is not an answer"
        );
        // The helper failed: the provider is sent the next step, which asks again.
        let _ = pump_for(
            &mut service,
            &mut portal,
            |service| matches!(service.prompts.get(&FIRST), Some(PassphrasePrompt::Polkit(dialog)) if dialog.passphrase().notice.is_some() && dialog.is_asking()),
        );
        assert!(service.is_open(), "a failure is not an answer");
        let mut actions = type_text(&mut service, &mut portal, "hunter2");
        if actions.is_empty() {
            actions = pump_for(&mut service, &mut portal, |_| false);
        }
        assert_eq!(
            actions,
            vec![SecretAction::Authenticated {
                request: FIRST,
                identity: format!("unix-user:{name}"),
            }]
        );
        assert!(!service.is_open(), "the prompt is gone once the helper said so");
    }

    #[test]
    fn escape_declines_a_polkit_prompt_and_a_lock_declines_it_too() {
        let (mut service, mut portal, _helper, _) = polkit_open();
        pump_for(&mut service, &mut portal, asking);
        assert_eq!(
            pump(&mut service, &mut portal, &mut [key(1)]),
            vec![SecretAction::Decline(FIRST)]
        );
        assert!(!service.is_open());

        let (mut service, mut portal, _helper, _) = polkit_open();
        pump_for(&mut service, &mut portal, asking);
        assert_eq!(
            service.set_locked(true, &mut portal),
            vec![SecretAction::Decline(FIRST)]
        );
    }

    #[test]
    fn no_log_line_and_no_debug_output_holds_the_polkit_password() {
        let logged = gnoblin_log::event::capture::logged(|| {
            let (mut service, mut portal, _helper, _) = polkit_open();
            pump_for(&mut service, &mut portal, asking);
            let mut actions = type_text(&mut service, &mut portal, "hunter2");
            if actions.is_empty() {
                actions = pump_for(&mut service, &mut portal, |_| false);
            }
            assert_eq!(actions.len(), 1, "the password was accepted");
            assert!(!format!("{actions:?}").contains("hunter2"));
        });
        for line in &logged {
            let shown = format!("{} {} {}", line.component, line.message, line.fields_line());
            assert!(!shown.contains("hunter2"), "{shown}");
        }
    }
}
