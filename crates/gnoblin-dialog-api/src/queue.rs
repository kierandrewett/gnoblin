//! [`DialogQueue`]: a whole [`UiProvider`] over a [`Painter`]: one dialog on screen, a FIFO of admitted requests behind it, and
//! the verdict of each request once it settles.
//!
//! A provider writes only its [`Painter`] (how a dialog looks, with whatever UI library it ships); the queue, the deadlines, the
//! lock, and through [`crate::screens`] the keys, the focus and the typed text are the same for every provider. The queue is
//! pure: the owner passes the time in, feeds keys and pointer input in, and collects what happened.
//!
//! # Dialog mapping
//!
//! | Interface                                                           | Dialog                     |
//! | ------------------------------------------------------------------- | -------------------------- |
//! | ScreenCast, Screenshot, RemoteDesktop, InputCapture, Secret, Access | consent                    |
//! | Secret                                                              | passphrase (keyring, polkit) |
//! | any other interface, or the file and app choosers                   | refused: `unsupported-ui`  |
//!
//! # Verdicts
//!
//! - Consent `Allow`: `Handled(allowed)`. `Deny` or Escape: `Cancelled(User)`.
//! - A passphrase dialog's Cancel or Escape (or Close once it failed): `Cancelled(User)`. What the user typed, or the account
//!   they chose, does not settle the request: it is a reply ([`UiProvider::take_replies`]), and the owner sends the next step
//!   ([`UiProvider::update`]) or ends the request ([`UiProvider::cancel`]).
//! - Deadline reached while the dialog is open: `Cancelled(Timeout)`.
//! - Requester gone ([`UiProvider::cancel`]): `Cancelled(RequesterGone)`.
//! - Session locked while open or queued: `Error(Locked)`.
//! - Refused at admission: no verdict; [`UiProvider::submit`] returns the error.
//!
//! A consent request is admitted through the portal's [`Queue`] (its caps and per-app rate). A passphrase dialog is the
//! compositor's own request (its request layer already limits who may ask), so only the lock refuses it.

use std::collections::VecDeque;

use gnoblin_portal_core::model::{Dialog, Interface, PassphraseReply, ScreenKey, Settled};
use gnoblin_portal_core::{
    CancelReason, Effect, Event, Negotiation, PortalError, PortalProvider, Queue, Refusal, Verdict,
};
use gnoblin_types::{RequestId, Tick};

use crate::frame::DialogFrame;
use crate::provider::{SubmitOutcome, UiProvider};
use crate::screens::{DialogControl, DialogScreen, DialogStep};
use crate::style::{DialogScheme, DialogStyle};

/// How a dialog is drawn: the scheme and the look it opened with, and the largest frame it may take.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DialogLook {
    /// Light or dark.
    pub scheme: DialogScheme,
    /// The clamped look.
    pub style: DialogStyle,
    /// The largest frame, in pixels: the output the dialog sits on.
    pub bounds: (usize, usize),
}

/// What a painter draws: the open dialog, the time (for the arm delay) and what the pointer is over or holds down.
#[derive(Debug)]
pub struct DialogView<'a> {
    /// The open dialog.
    pub screen: &'a DialogScreen,
    /// The time the dialog is drawn at.
    pub now: Tick,
    /// What the pointer is over, if anything.
    pub hover: Option<DialogControl>,
}

/// The part of a provider that is its own: how a dialog looks.
///
/// The painter decides nothing: it draws the [`DialogView`] it is given and says what a pointer is over, and the queue turns that into
/// the screen's rules.
pub trait Painter: Send {
    /// Draws `view` and returns the picture, no larger than `look.bounds`.
    fn paint(&mut self, view: &DialogView<'_>, look: &DialogLook) -> DialogFrame;

    /// What the pointer at frame pixel `(x, y)` is over, in the frame painted last. `None` over nothing that can be pressed.
    fn target(&self, x: f32, y: f32) -> Option<DialogControl>;
}

/// Whether the queue serves `interface` with `dialog`.
fn serves(interface: Interface, dialog: &Dialog) -> bool {
    matches!(
        (interface, dialog),
        (
            Interface::ScreenCast
                | Interface::Screenshot
                | Interface::RemoteDesktop
                | Interface::InputCapture
                | Interface::Secret
                | Interface::Access,
            Dialog::Consent(_),
        ) | (Interface::Secret, Dialog::Passphrase(_))
    )
}

/// A request that has been admitted and is waiting for its turn.
struct QueuedDialog {
    request: RequestId,
    interface: Interface,
    dialog: Dialog,
    timeout_ms: u64,
}

/// The request on screen.
struct OpenDialog {
    request: RequestId,
    negotiation: Negotiation,
    screen: DialogScreen,
    /// The look the dialog opened with; a configuration change never restyles a dialog mid-request.
    look: DialogLook,
    hover: Option<DialogControl>,
    /// Whether the last picture showed Allow armed, so the clock redraws it once when the arm delay passes.
    armed: bool,
    /// Set by any change; cleared when the dialog is painted.
    dirty: bool,
}

/// A provider made of the shared dialog rules and a [`Painter`]. See the module documentation.
pub struct DialogQueue<P: Painter> {
    painter: P,
    queue: Queue,
    locked: bool,
    look: DialogLook,
    now: Tick,
    active: Option<OpenDialog>,
    waiting: VecDeque<QueuedDialog>,
    outcomes: Vec<(RequestId, Verdict)>,
    replies: Vec<(RequestId, PassphraseReply)>,
    /// The picture painted last and not yet taken, and its size.
    ready: Option<DialogFrame>,
    size: Option<(usize, usize)>,
    /// The bytes last handed out, so an unchanged picture is not handed out twice.
    shown: Option<Vec<u8>>,
}

impl<P: Painter> DialogQueue<P> {
    /// A provider that draws with `painter`, dark, within `width` by `height` pixels until the owner sets other bounds.
    #[must_use]
    pub fn new(painter: P, width: usize, height: usize) -> Self {
        Self {
            painter,
            queue: Queue::new(),
            locked: false,
            look: DialogLook {
                scheme: DialogScheme::Dark,
                style: DialogStyle::default(),
                bounds: (width, height),
            },
            now: Tick::ZERO,
            active: None,
            waiting: VecDeque::new(),
            outcomes: Vec::new(),
            replies: Vec::new(),
            ready: None,
            size: None,
            shown: None,
        }
    }

    /// Paints the open dialog when it changed. The picture waits for [`UiProvider::take_frame`].
    fn paint(&mut self) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        if let DialogScreen::Consent(consent) = &active.screen {
            let armed = consent.armed(self.now);
            if armed != active.armed {
                active.armed = armed;
                active.dirty = true;
            }
        }
        if !active.dirty {
            return;
        }
        active.dirty = false;
        let view = DialogView {
            screen: &active.screen,
            now: self.now,
            hover: active.hover,
        };
        let frame = self.painter.paint(&view, &active.look);
        self.size = Some((frame.width(), frame.height()));
        if self.shown.as_deref() != Some(frame.bytes()) {
            self.ready = Some(frame);
        }
    }

    /// Starts `waiting` now.
    fn open(&mut self, waiting: QueuedDialog) {
        // The built-in provider's only effect is `OpenUi`, which the dialog opened here already is.
        let (negotiation, _) = Negotiation::start(
            waiting.request,
            waiting.interface,
            PortalProvider::Builtin,
            self.now,
            0,
            waiting.timeout_ms,
        );
        let Some(screen) = DialogScreen::new(waiting.dialog) else {
            // `serves` admitted only dialogs a screen shows.
            self.outcomes
                .push((waiting.request, Verdict::Error(PortalError::UnsupportedUi)));
            return;
        };
        self.shown = None;
        self.active = Some(OpenDialog {
            request: waiting.request,
            negotiation,
            screen,
            look: self.look,
            hover: None,
            armed: false,
            dirty: true,
        });
        self.paint();
    }

    /// Acts on what a key or a release did to the open dialog.
    fn step(&mut self, step: DialogStep) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        active.dirty = true;
        if let Some(reply) = step.reply {
            self.replies.push((active.request, reply));
        }
        if let Some(settled) = step.settled {
            let verdict = match settled {
                Settled::Granted(grant) => Verdict::Handled(grant),
                Settled::Denied | Settled::Cancelled => Verdict::Cancelled(CancelReason::User),
            };
            let effects = active.negotiation.handle(Event::UiVerdict(verdict), self.now);
            self.apply(effects);
        }
        self.paint();
    }

    /// Carries out the effects of a negotiation step. A `Finish` ends the open request and starts the next one in line.
    fn apply(&mut self, effects: Vec<Effect>) {
        let finished = effects.into_iter().find_map(|effect| match effect {
            Effect::Finish(verdict) => Some(verdict),
            _ => None,
        });
        let Some(verdict) = finished else {
            return;
        };
        if let Some(active) = self.active.take() {
            self.queue.complete(active.request);
            self.outcomes.push((active.request, verdict));
        }
        self.ready = None;
        self.size = None;
        if !self.locked
            && let Some(next) = self.waiting.pop_front()
        {
            self.open(next);
        }
    }
}

impl<P: Painter> UiProvider for DialogQueue<P> {
    fn size(&self) -> (usize, usize) {
        match (self.active.as_ref(), self.size) {
            (Some(_), Some(size)) => size,
            _ => self.look.bounds,
        }
    }

    fn set_scheme(&mut self, scheme: DialogScheme) {
        self.look.scheme = scheme;
    }

    fn set_style(&mut self, style: DialogStyle) {
        self.look.style = style;
    }

    fn set_bounds(&mut self, width: usize, height: usize) {
        if self.look.bounds == (width, height) {
            return;
        }
        self.look.bounds = (width, height);
        // The open dialog keeps its scheme and style but never outgrows its output.
        if let Some(active) = self.active.as_mut() {
            active.look.bounds = (width, height);
            active.dirty = true;
        }
        self.paint();
    }

    fn active_request(&self) -> Option<RequestId> {
        self.active.as_ref().map(|active| active.request)
    }

    fn waiting(&self) -> usize {
        self.waiting.len()
    }

    fn submit(
        &mut self,
        request: RequestId,
        app_id: &str,
        interface: Interface,
        dialog: Dialog,
        timeout_ms: u64,
        now: Tick,
    ) -> Result<SubmitOutcome, PortalError> {
        if !serves(interface, &dialog) {
            return Err(PortalError::UnsupportedUi);
        }
        self.now = now;
        if matches!(dialog, Dialog::Passphrase(_)) {
            if self.locked {
                return Err(PortalError::Locked);
            }
        } else {
            self.queue
                .admit(request, app_id, now, self.locked)
                .map_err(Refusal::error)?;
        }
        let waiting = QueuedDialog {
            request,
            interface,
            dialog,
            timeout_ms,
        };
        if self.active.is_some() {
            self.waiting.push_back(waiting);
            return Ok(SubmitOutcome::Queued);
        }
        self.open(waiting);
        Ok(SubmitOutcome::Started)
    }

    fn update(&mut self, request: RequestId, dialog: Dialog) -> bool {
        let Dialog::Passphrase(passphrase) = dialog else {
            return false;
        };
        if let Some(active) = self.active.as_mut().filter(|active| active.request == request) {
            if !active.screen.update(passphrase) {
                return false;
            }
            active.dirty = true;
            self.paint();
            return true;
        }
        match self.waiting.iter_mut().find(|waiting| waiting.request == request) {
            Some(waiting) if matches!(waiting.dialog, Dialog::Passphrase(_)) => {
                waiting.dialog = Dialog::Passphrase(passphrase);
                true
            }
            _ => false,
        }
    }

    fn key(&mut self, key: ScreenKey, _repeat: bool) {
        let now = self.now;
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let step = active.screen.key(key, now);
        self.step(step);
    }

    fn pointer_press(&mut self, x: f32, y: f32) {
        let target = self.painter.target(x, y);
        let now = self.now;
        let Some(active) = self.active.as_mut() else {
            return;
        };
        active.screen.press(target, now);
        active.dirty = true;
        self.paint();
    }

    fn pointer_release(&mut self, x: f32, y: f32) {
        let target = self.painter.target(x, y);
        let now = self.now;
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let step = active.screen.release(target, now);
        self.step(step);
    }

    fn pointer_motion(&mut self, x: f32, y: f32) {
        let target = self.painter.target(x, y);
        let Some(active) = self.active.as_mut() else {
            return;
        };
        if active.hover != target {
            active.hover = target;
            active.dirty = true;
            self.paint();
        }
    }

    fn tick(&mut self, now: Tick) {
        self.now = now;
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let effects = active.negotiation.handle(Event::Tick, now);
        self.apply(effects);
        self.paint();
    }

    fn take_frame(&mut self) -> Option<DialogFrame> {
        let frame = self.ready.take()?;
        self.shown = Some(frame.bytes().to_vec());
        Some(frame)
    }

    fn redraw(&mut self) {
        if let Some(active) = self.active.as_mut() {
            active.dirty = true;
            self.shown = None;
        }
        self.paint();
    }

    fn take_outcomes(&mut self) -> Vec<(RequestId, Verdict)> {
        std::mem::take(&mut self.outcomes)
    }

    fn take_replies(&mut self) -> Vec<(RequestId, PassphraseReply)> {
        std::mem::take(&mut self.replies)
    }

    fn cancel(&mut self, request: RequestId) -> bool {
        if self.active_request() == Some(request) {
            let now = self.now;
            let effects = self
                .active
                .as_mut()
                .map(|active| active.negotiation.handle(Event::RequesterGone, now))
                .unwrap_or_default();
            self.apply(effects);
            return true;
        }
        let Some(index) = self.waiting.iter().position(|waiting| waiting.request == request) else {
            return false;
        };
        self.waiting.remove(index);
        self.queue.complete(request);
        self.outcomes
            .push((request, Verdict::Cancelled(CancelReason::RequesterGone)));
        true
    }

    fn set_locked(&mut self, locked: bool) {
        self.locked = locked;
        if !locked {
            return;
        }
        self.queue.lock();
        for waiting in std::mem::take(&mut self.waiting) {
            self.outcomes
                .push((waiting.request, Verdict::Error(PortalError::Locked)));
        }
        let now = self.now;
        let effects = self
            .active
            .as_mut()
            .map(|active| active.negotiation.handle(Event::Locked, now))
            .unwrap_or_default();
        self.apply(effects);
    }
}

#[cfg(test)]
mod tests {
    use gnoblin_portal_core::model::{
        ARM_DELAY_MS, Consent, Grant, Passphrase, PassphraseKind, PassphraseReply, PassphraseState,
    };
    use gnoblin_secret::SecretText;

    use super::*;

    /// Draws a 100 by 50 frame whose first pixel counts the paints; Deny is the left half, Allow the right.
    struct Counter(u8);

    impl Painter for Counter {
        fn paint(&mut self, _view: &DialogView<'_>, _look: &DialogLook) -> DialogFrame {
            self.0 = self.0.wrapping_add(1);
            DialogFrame::filled(100, 50, [self.0, 0, 0, 255])
        }
        fn target(&self, x: f32, _y: f32) -> Option<DialogControl> {
            Some(if x < 50.0 {
                DialogControl::Deny
            } else {
                DialogControl::Allow
            })
        }
    }

    fn queue() -> DialogQueue<Counter> {
        DialogQueue::new(Counter(0), 640, 360)
    }

    fn consent(queue: &mut DialogQueue<Counter>, request: u64, app: &str) -> Result<SubmitOutcome, PortalError> {
        queue.submit(
            RequestId::new(request),
            app,
            Interface::Screenshot,
            Dialog::Consent(Consent::open(app, "Share?", Tick::ZERO)),
            10_000,
            Tick::ZERO,
        )
    }

    fn passphrase() -> Dialog {
        Dialog::Passphrase(Passphrase::keyring("Unlock", "The login keyring", "org.example.App"))
    }

    #[test]
    fn requests_queue_and_the_next_opens_when_one_settles() {
        let mut queue = queue();
        assert_eq!(consent(&mut queue, 1, "a"), Ok(SubmitOutcome::Started));
        assert_eq!(consent(&mut queue, 2, "b"), Ok(SubmitOutcome::Queued));
        assert_eq!(queue.size(), (100, 50), "the open dialog's size");
        assert!(queue.take_frame().is_some());
        assert!(queue.take_frame().is_none(), "an unchanged picture is handed out once");
        queue.key(ScreenKey::Escape, false);
        assert_eq!(
            queue.take_outcomes(),
            vec![(RequestId::new(1), Verdict::Cancelled(CancelReason::User))]
        );
        assert_eq!(queue.active_request(), Some(RequestId::new(2)));
    }

    #[test]
    fn allow_needs_the_arm_delay_and_a_click_on_it() {
        let mut queue = queue();
        consent(&mut queue, 1, "a").expect("admitted");
        queue.pointer_press(80.0, 10.0);
        queue.pointer_release(80.0, 10.0);
        assert!(queue.take_outcomes().is_empty(), "Allow is off before the arm delay");
        queue.tick(Tick::new(ARM_DELAY_MS));
        queue.pointer_press(80.0, 10.0);
        queue.pointer_release(80.0, 10.0);
        assert_eq!(
            queue.take_outcomes(),
            vec![(RequestId::new(1), Verdict::Handled(Grant::Allowed))]
        );
    }

    #[test]
    fn a_passphrase_answer_is_a_reply_and_the_owner_moves_the_dialog_on() {
        let mut queue = queue();
        let request = RequestId::new(9);
        assert_eq!(
            queue.submit(request, "keyring", Interface::Secret, passphrase(), 10_000, Tick::ZERO),
            Ok(SubmitOutcome::Started)
        );
        for character in "pw".chars() {
            queue.key(ScreenKey::Text(character), false);
        }
        queue.key(ScreenKey::Enter, false);
        assert_eq!(
            queue.take_replies(),
            vec![(request, PassphraseReply::Answer(SecretText::new("pw")))]
        );
        assert!(
            queue.take_outcomes().is_empty(),
            "an answer does not settle the request"
        );
        let mut next = Passphrase::keyring("Unlock", "The login keyring", "org.example.App");
        next.state = PassphraseState::Failed("No.".to_owned());
        next.kind = PassphraseKind::Keyring;
        assert!(queue.update(request, Dialog::Passphrase(next)));
        assert!(!queue.update(RequestId::new(10), passphrase()), "not admitted");
        assert!(queue.cancel(request));
        assert_eq!(
            queue.take_outcomes(),
            vec![(request, Verdict::Cancelled(CancelReason::RequesterGone))]
        );
    }

    #[test]
    fn a_lock_settles_everything_and_refuses_new_requests() {
        let mut queue = queue();
        consent(&mut queue, 1, "a").expect("admitted");
        queue
            .submit(
                RequestId::new(2),
                "keyring",
                Interface::Secret,
                passphrase(),
                10_000,
                Tick::ZERO,
            )
            .expect("admitted");
        queue.set_locked(true);
        let mut settled = queue.take_outcomes();
        settled.sort_by_key(|(request, _)| *request);
        assert_eq!(
            settled,
            vec![
                (RequestId::new(1), Verdict::Error(PortalError::Locked)),
                (RequestId::new(2), Verdict::Error(PortalError::Locked)),
            ]
        );
        assert_eq!(consent(&mut queue, 3, "a"), Err(PortalError::Locked));
        assert_eq!(
            queue.submit(
                RequestId::new(4),
                "keyring",
                Interface::Secret,
                passphrase(),
                1,
                Tick::ZERO
            ),
            Err(PortalError::Locked)
        );
    }

    #[test]
    fn a_dialog_past_its_deadline_times_out_and_a_wrong_kind_is_refused() {
        let mut queue = queue();
        consent(&mut queue, 1, "a").expect("admitted");
        queue.tick(Tick::new(10_000));
        assert_eq!(
            queue.take_outcomes(),
            vec![(RequestId::new(1), Verdict::Cancelled(CancelReason::Timeout))]
        );
        assert_eq!(
            queue.submit(
                RequestId::new(2),
                "a",
                Interface::Screenshot,
                passphrase(),
                1,
                Tick::ZERO
            ),
            Err(PortalError::UnsupportedUi)
        );
    }

    /// Gnoblin never served `org.freedesktop.impl.portal.FileChooser` or `AppChooser` (`gnoblin.portal` does not list them
    /// and `portals.conf` routes them to `gtk` or `kde`). A `portal.ui` request naming one is answered `unsupported-ui`, as
    /// std's dialogs answered it, and nothing opens.
    #[test]
    fn the_choosers_are_refused_as_unsupported() {
        let mut queue = queue();
        for (request, interface) in [(1, Interface::FileChooser), (2, Interface::AppChooser)] {
            assert_eq!(
                queue.submit(
                    RequestId::new(request),
                    "a",
                    interface,
                    Dialog::Consent(Consent::open("a", "Open a file?", Tick::ZERO)),
                    10_000,
                    Tick::ZERO,
                ),
                Err(PortalError::UnsupportedUi),
                "{interface:?}"
            );
        }
        assert_eq!(queue.active_request(), None);
    }
}
