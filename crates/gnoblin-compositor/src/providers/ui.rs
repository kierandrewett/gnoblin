//! [`SlotUi`]: the portal service's UI, which is whatever provider is registered, or none, reached by message.
//!
//! The dialogs are plugin code, and plugin code never runs on the compositor's thread. The provider lives on the thread that
//! registered it (the plugin host's, [`UiHost`]); the compositor's handle never calls it. Each call the portal service makes is
//! queued here and handed to that thread as a job, which runs the provider and posts back what it shows and decides (the
//! frame, the open request, the verdicts, the passphrase replies). The compositor reads those from the last message and never
//! waits for the provider.
//!
//! Every request fails closed:
//!
//! - With no provider a request is refused `no-ui` at once, and nothing is held, drawn or settled.
//! - A request the provider never took within its deadline (`timeout_ms` from submission, plus [`GRACE_MS`]) is refused
//!   `error(provider-failed)`: the host is gone or hung. An open dialog the provider has not settled by its own deadline plus
//!   the grace is `cancelled(timeout)`. A queued request waits for its turn while the host answers, and is refused the same way
//!   once the host has stopped answering for [`GRACE_MS`].
//! - A lock settles every held request `error(locked)` here, whatever the provider does.
//! - A provider that ends leaves no request waiting: each one it held settles `error(no-ui)`.
//! - The provider's thread is woken for the clock only while the provider holds work a tick can change (a request the
//!   compositor tracks, a dialog it reported open, requests it reported waiting). An idle session posts it no job.
//!
//! A hung host therefore holds no consent: it is never granted, and the compositor goes on.

use std::collections::{BTreeMap, VecDeque};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use gnoblin_dialog_api::frame::DialogFrame;
use gnoblin_dialog_api::provider::{SubmitOutcome, UiProvider};
use gnoblin_dialog_api::style::{DialogScheme, DialogStyle};
use gnoblin_portal_core::model::{Dialog, Interface, PassphraseReply, ScreenKey};
use gnoblin_portal_core::{CancelReason, PortalError, Verdict};
use gnoblin_types::{RequestId, Tick};

use super::slots::ProviderId;

/// How long past its deadline a request is given for the provider's answer to arrive, in milliseconds; also how long the host may
/// leave a job unrun before its queued requests are refused.
pub const GRACE_MS: u64 = 1_000;

/// The most calls held for a host that has not run the last job. Past it, input and the clock are dropped and a new request is
/// refused `busy`; a host that far behind is not answering.
const CALLS_CAP: usize = 512;

/// A call to run on the provider's thread.
pub type UiJob = Box<dyn FnOnce() + Send>;

/// Where a provider's calls run: hands a job to the thread that serves the provider, and says `false` when that thread is gone,
/// in which case the job was dropped without running.
pub type UiHost = Arc<dyn Fn(UiJob) -> bool + Send + Sync>;

/// A thread of its own that runs the jobs it is given, in order, for a provider that is not a plugin's (a test's). It ends when
/// the last clone of the host is dropped.
#[must_use]
pub fn ui_thread() -> UiHost {
    let (sender, jobs) = channel::<UiJob>();
    let spawned = std::thread::Builder::new()
        .name("gnoblin-dialogs".to_owned())
        .spawn(move || {
            for job in jobs {
                job();
            }
        });
    let sender = Mutex::new(spawned.ok().map(|_| sender));
    Arc::new(move |job| {
        let sender: Option<Sender<UiJob>> = sender.lock().unwrap_or_else(PoisonError::into_inner).clone();
        sender.is_some_and(|sender| sender.send(job).is_ok())
    })
}

/// One call the portal service made, waiting for the provider's thread.
enum ProviderCall {
    Scheme(DialogScheme),
    Style(DialogStyle),
    Bounds(usize, usize),
    Submit {
        request: RequestId,
        app_id: String,
        interface: Interface,
        dialog: Dialog,
        timeout_ms: u64,
        now: Tick,
    },
    Update(RequestId, Dialog),
    Key(ScreenKey, bool),
    Press(f32, f32),
    Release(f32, f32),
    Motion(f32, f32),
    Tick(Tick),
    Redraw,
    Cancel(RequestId),
    Locked(bool),
}

impl ProviderCall {
    /// Whether the call may be dropped for a host that is far behind: it changes nothing a request is owed.
    const fn droppable(&self) -> bool {
        matches!(
            self,
            Self::Key(..) | Self::Press(..) | Self::Release(..) | Self::Motion(..) | Self::Tick(_) | Self::Redraw
        )
    }
}

/// The provider, which only jobs on its thread touch.
type Cell = Arc<Mutex<Option<Box<dyn UiProvider + Send>>>>;

/// The registered provider.
struct ServedProvider {
    id: ProviderId,
    cell: Cell,
    host: UiHost,
}

/// A request the provider holds, as the compositor tracks it.
struct HeldRequest {
    timeout_ms: u64,
    submitted: Tick,
    /// The provider took it.
    acked: bool,
    /// When the provider was first seen showing it.
    opened: Option<Tick>,
}

/// What the provider said after the last job: its state, and what it handed out.
struct ProviderReport {
    id: ProviderId,
    size: (usize, usize),
    active: Option<RequestId>,
    waiting: usize,
    frame: Option<DialogFrame>,
    settled: Vec<(RequestId, Verdict)>,
    replies: Vec<(RequestId, PassphraseReply)>,
    taken: Vec<RequestId>,
}

/// The shared state of the slot.
#[derive(Default)]
struct UiState {
    served: Option<ServedProvider>,
    scheme: DialogScheme,
    style: DialogStyle,
    bounds: Option<(usize, usize)>,
    locked: bool,
    now: Tick,
    calls: VecDeque<ProviderCall>,
    /// When the job now posted was posted; `None` when none waits.
    posted: Option<Tick>,
    held: BTreeMap<RequestId, HeldRequest>,
    // What the provider last said.
    size: Option<(usize, usize)>,
    active: Option<RequestId>,
    waiting: usize,
    frame: Option<DialogFrame>,
    settled: Vec<(RequestId, Verdict)>,
    replies: Vec<(RequestId, PassphraseReply)>,
}

impl UiState {
    /// Ends `request` with `verdict`, if it is still held.
    fn settle(&mut self, request: RequestId, verdict: Verdict) {
        if self.held.remove(&request).is_some() {
            self.replies.retain(|(replied, _)| *replied != request);
            self.settled.push((request, verdict));
        }
    }

    /// Ends every held request with `verdict`.
    fn settle_all(&mut self, verdict: &Verdict) {
        for request in self.held.keys().copied().collect::<Vec<_>>() {
            self.settle(request, verdict.clone());
        }
    }

    /// Queues `call` for the provider. A host far behind gets no more input, and its calls that a request is owed still go.
    fn push(&mut self, call: ProviderCall) {
        match (self.calls.back_mut(), &call) {
            (Some(ProviderCall::Tick(last)), ProviderCall::Tick(now)) => {
                *last = *now;
                return;
            }
            (Some(ProviderCall::Motion(x, y)), ProviderCall::Motion(nx, ny)) => {
                (*x, *y) = (*nx, *ny);
                return;
            }
            _ => {}
        }
        if self.calls.len() >= CALLS_CAP && call.droppable() {
            return;
        }
        self.calls.push_back(call);
    }

    /// Whether the provider holds work a tick can change: a request the compositor still tracks, a dialog the provider
    /// last reported open, or requests it reported waiting. The report is what the provider said after its last job, so
    /// a provider that is still showing a dialog the compositor ended keeps being ticked until it says it has closed it.
    fn provider_has_work(&self) -> bool {
        !self.held.is_empty() || self.active.is_some() || self.waiting > 0
    }

    /// Refuses what is past its deadline.
    fn expire(&mut self) {
        let now = self.now.get();
        let stalled = self
            .posted
            .is_some_and(|posted| now.saturating_sub(posted.get()) > GRACE_MS);
        let mut expired = Vec::new();
        for (request, held) in &self.held {
            let from = match (held.acked, held.opened) {
                (_, Some(opened)) => opened,
                (false, None) => held.submitted,
                // Queued behind another dialog: it waits for its turn while the host answers.
                (true, None) if stalled => held.submitted,
                (true, None) => continue,
            };
            if now >= from.get().saturating_add(held.timeout_ms).saturating_add(GRACE_MS) {
                let verdict = if held.acked {
                    Verdict::Cancelled(CancelReason::Timeout)
                } else {
                    Verdict::Error(PortalError::ProviderFailed)
                };
                expired.push((*request, verdict));
            }
        }
        for (request, verdict) in expired {
            self.settle(request, verdict);
            self.push(ProviderCall::Cancel(request));
        }
    }

    /// Takes what the provider's thread reported.
    fn merge(&mut self, report: ProviderReport) {
        if self.served.as_ref().is_none_or(|served| served.id != report.id) {
            return;
        }
        for request in report.taken {
            if let Some(held) = self.held.get_mut(&request) {
                held.acked = true;
            }
        }
        for (request, verdict) in report.settled {
            self.settle(request, verdict);
        }
        for (request, reply) in report.replies {
            if self.held.contains_key(&request) {
                self.replies.push((request, reply));
            }
        }
        self.size = Some(report.size);
        self.active = report.active;
        self.waiting = report.waiting;
        let now = self.now;
        if let Some(held) = report.active.and_then(|active| self.held.get_mut(&active))
            && held.opened.is_none()
        {
            held.opened = Some(now);
        }
        if report.frame.is_some() {
            self.frame = report.frame;
        }
    }
}

/// The shared half of the slot.
#[derive(Default)]
pub(super) struct UiShared(Mutex<UiState>);

impl UiShared {
    fn lock(&self) -> MutexGuard<'_, UiState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes `ui`, served on `host`, the provider, after telling it what the session last told its predecessor.
    pub(super) fn install(self: &Arc<Self>, id: ProviderId, host: UiHost, ui: Box<dyn UiProvider + Send>) {
        {
            let mut state = self.lock();
            state.served = Some(ServedProvider {
                id,
                cell: Arc::new(Mutex::new(Some(ui))),
                host,
            });
            state.calls.clear();
            state.posted = None;
            state.size = None;
            state.active = None;
            state.waiting = 0;
            state.frame = None;
            let (scheme, style, bounds, locked) = (state.scheme, state.style, state.bounds, state.locked);
            state.push(ProviderCall::Scheme(scheme));
            state.push(ProviderCall::Style(style));
            if let Some((width, height)) = bounds {
                state.push(ProviderCall::Bounds(width, height));
            }
            if locked {
                state.push(ProviderCall::Locked(true));
            }
        }
        self.post();
    }

    /// Ends the provider `id`: what it held settles `error(no-ui)` now, and the provider is closed and dropped on its own thread.
    pub(super) fn remove(&self, id: ProviderId) {
        let served = {
            let mut state = self.lock();
            if state.served.as_ref().is_none_or(|served| served.id != id) {
                return;
            }
            let served = state.served.take();
            state.settle_all(&Verdict::Error(PortalError::NoUi));
            state.calls.clear();
            state.posted = None;
            state.size = None;
            state.active = None;
            state.waiting = 0;
            state.frame = None;
            served
        };
        let Some(served) = served else {
            return;
        };
        let cell = Arc::clone(&served.cell);
        // Closed on the provider's own thread, so the compositor never waits for a provider that is busy or hung. A host that is
        // gone drops the job and its provider with it.
        let _ = (served.host)(Box::new(move || {
            let provider = cell.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some(mut provider) = provider {
                let _ = provider.close();
            }
        }));
    }

    /// Hands the queued calls to the provider's thread, unless a job is already waiting there.
    fn post(self: &Arc<Self>) {
        let host = {
            let mut state = self.lock();
            if state.posted.is_some() || state.calls.is_empty() {
                return;
            }
            let Some(served) = state.served.as_ref() else {
                state.calls.clear();
                return;
            };
            let host = Arc::clone(&served.host);
            state.posted = Some(state.now);
            host
        };
        let shared = Arc::clone(self);
        if !host(Box::new(move || shared.serve())) {
            // The host is gone: nothing it held will be answered.
            let mut state = self.lock();
            state.posted = None;
            state.calls.clear();
            state.settle_all(&Verdict::Error(PortalError::NoUi));
        }
    }

    /// Runs on the provider's thread: makes the queued calls and reports what the provider says afterwards.
    fn serve(self: &Arc<Self>) {
        loop {
            let (id, cell, calls) = {
                let mut state = self.lock();
                let Some(served) = state.served.as_ref() else {
                    state.posted = None;
                    return;
                };
                let (id, cell) = (served.id, Arc::clone(&served.cell));
                let calls: Vec<ProviderCall> = state.calls.drain(..).collect();
                if calls.is_empty() {
                    state.posted = None;
                    return;
                }
                (id, cell, calls)
            };
            let report = {
                let mut provider = cell.lock().unwrap_or_else(PoisonError::into_inner);
                let Some(provider) = provider.as_mut() else {
                    return;
                };
                Self::run(id, provider.as_mut(), calls)
            };
            self.lock().merge(report);
        }
    }

    /// Makes `calls` on `provider` and reads what it says now.
    fn run(id: ProviderId, provider: &mut dyn UiProvider, calls: Vec<ProviderCall>) -> ProviderReport {
        let mut settled = Vec::new();
        let mut taken = Vec::new();
        for call in calls {
            match call {
                ProviderCall::Scheme(scheme) => provider.set_scheme(scheme),
                ProviderCall::Style(style) => provider.set_style(style),
                ProviderCall::Bounds(width, height) => provider.set_bounds(width, height),
                ProviderCall::Submit {
                    request,
                    app_id,
                    interface,
                    dialog,
                    timeout_ms,
                    now,
                } => match provider.submit(request, &app_id, interface, dialog, timeout_ms, now) {
                    Ok(_) => taken.push(request),
                    Err(error) => settled.push((request, Verdict::Error(error))),
                },
                ProviderCall::Update(request, dialog) => {
                    let _ = provider.update(request, dialog);
                }
                ProviderCall::Key(key, repeat) => provider.key(key, repeat),
                ProviderCall::Press(x, y) => provider.pointer_press(x, y),
                ProviderCall::Release(x, y) => provider.pointer_release(x, y),
                ProviderCall::Motion(x, y) => provider.pointer_motion(x, y),
                ProviderCall::Tick(now) => provider.tick(now),
                ProviderCall::Redraw => provider.redraw(),
                ProviderCall::Cancel(request) => {
                    let _ = provider.cancel(request);
                }
                ProviderCall::Locked(locked) => provider.set_locked(locked),
            }
        }
        settled.extend(provider.take_outcomes());
        ProviderReport {
            id,
            size: provider.size(),
            active: provider.active_request(),
            waiting: provider.waiting(),
            frame: provider.take_frame(),
            settled,
            replies: provider.take_replies(),
            taken,
        }
    }
}

/// The portal service's handle on the UI slot. Cloning shares the slot.
#[derive(Clone)]
pub struct SlotUi(Arc<UiShared>);

impl SlotUi {
    pub(super) fn new(shared: Arc<UiShared>) -> Self {
        Self(shared)
    }

    /// Queues `call` and hands it to the provider's thread.
    fn call(&self, call: ProviderCall) {
        let queued = {
            let mut state = self.0.lock();
            if state.served.is_none() {
                false
            } else {
                state.push(call);
                true
            }
        };
        if queued {
            self.0.post();
        }
    }
}

impl UiProvider for SlotUi {
    fn size(&self) -> (usize, usize) {
        let state = self.0.lock();
        state.size.or(state.bounds).unwrap_or((0, 0))
    }

    fn set_scheme(&mut self, scheme: DialogScheme) {
        self.0.lock().scheme = scheme;
        self.call(ProviderCall::Scheme(scheme));
    }

    fn set_style(&mut self, style: DialogStyle) {
        self.0.lock().style = style;
        self.call(ProviderCall::Style(style));
    }

    fn set_bounds(&mut self, width: usize, height: usize) {
        {
            let mut state = self.0.lock();
            if state.bounds == Some((width, height)) {
                return;
            }
            state.bounds = Some((width, height));
        }
        self.call(ProviderCall::Bounds(width, height));
    }

    fn active_request(&self) -> Option<RequestId> {
        let state = self.0.lock();
        state.active.filter(|active| state.held.contains_key(active))
    }

    fn waiting(&self) -> usize {
        self.0.lock().waiting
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
        let outcome = {
            let mut state = self.0.lock();
            if state.served.is_none() {
                return Err(PortalError::NoUi);
            }
            if state.locked {
                return Err(PortalError::Locked);
            }
            if state.calls.len() >= CALLS_CAP {
                return Err(PortalError::Busy);
            }
            state.now = state.now.max(now);
            let outcome = if state.held.is_empty() {
                SubmitOutcome::Started
            } else {
                SubmitOutcome::Queued
            };
            state.held.insert(
                request,
                HeldRequest {
                    timeout_ms,
                    submitted: now,
                    acked: false,
                    opened: None,
                },
            );
            state.push(ProviderCall::Submit {
                request,
                app_id: app_id.to_owned(),
                interface,
                dialog,
                timeout_ms,
                now,
            });
            outcome
        };
        self.0.post();
        Ok(outcome)
    }

    fn update(&mut self, request: RequestId, dialog: Dialog) -> bool {
        {
            let mut state = self.0.lock();
            let now = state.now;
            let Some(held) = state.held.get_mut(&request) else {
                return false;
            };
            // A new step is a new question: its time counts from now.
            if held.opened.is_some() {
                held.opened = Some(now);
            }
            state.push(ProviderCall::Update(request, dialog));
        }
        self.0.post();
        true
    }

    fn key(&mut self, key: ScreenKey, repeat: bool) {
        self.call(ProviderCall::Key(key, repeat));
    }

    fn pointer_press(&mut self, x: f32, y: f32) {
        self.call(ProviderCall::Press(x, y));
    }

    fn pointer_release(&mut self, x: f32, y: f32) {
        self.call(ProviderCall::Release(x, y));
    }

    fn pointer_motion(&mut self, x: f32, y: f32) {
        self.call(ProviderCall::Motion(x, y));
    }

    fn tick(&mut self, now: Tick) {
        let wanted = {
            let mut state = self.0.lock();
            state.now = state.now.max(now);
            state.expire();
            state.provider_has_work()
        };
        if wanted {
            self.call(ProviderCall::Tick(now));
        } else {
            // Nothing the provider holds can change with the clock, so it is not woken for one. What `expire` queued
            // (the cancel of a request it ended) still goes.
            self.0.post();
        }
    }

    fn take_frame(&mut self) -> Option<DialogFrame> {
        self.0.lock().frame.take()
    }

    fn redraw(&mut self) {
        self.call(ProviderCall::Redraw);
    }

    fn take_outcomes(&mut self) -> Vec<(RequestId, Verdict)> {
        std::mem::take(&mut self.0.lock().settled)
    }

    fn take_replies(&mut self) -> Vec<(RequestId, PassphraseReply)> {
        std::mem::take(&mut self.0.lock().replies)
    }

    fn cancel(&mut self, request: RequestId) -> bool {
        {
            let mut state = self.0.lock();
            if !state.held.contains_key(&request) {
                return false;
            }
            state.settle(request, Verdict::Cancelled(CancelReason::RequesterGone));
        }
        self.call(ProviderCall::Cancel(request));
        true
    }

    fn set_locked(&mut self, locked: bool) {
        {
            let mut state = self.0.lock();
            state.locked = locked;
            if locked {
                state.settle_all(&Verdict::Error(PortalError::Locked));
                state.frame = None;
            }
        }
        self.call(ProviderCall::Locked(locked));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use gnoblin_dialog_api::testing::plain;
    use gnoblin_portal_core::model::{Consent, Grant, Passphrase};

    use super::super::ProviderSlots;
    use super::*;

    fn consent() -> Dialog {
        Dialog::Consent(Consent::open("org.example.App", "Share?", Tick::ZERO))
    }

    fn submit(ui: &mut SlotUi, request: u64, timeout_ms: u64, now: Tick) -> Result<SubmitOutcome, PortalError> {
        ui.submit(
            RequestId::new(request),
            "org.example.App",
            Interface::Screenshot,
            consent(),
            timeout_ms,
            now,
        )
    }

    /// Ticks `ui` until `done` says so, at most two seconds of wall time.
    fn until(ui: &mut SlotUi, now: Tick, mut done: impl FnMut(&mut SlotUi) -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(2) {
            ui.tick(now);
            if done(ui) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// A host that takes every job and never runs one: a plugin host thread that hangs.
    fn hung() -> (UiHost, Arc<Mutex<Vec<UiJob>>>) {
        let jobs = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&jobs);
        let host: UiHost = Arc::new(move |job| {
            kept.lock().unwrap_or_else(PoisonError::into_inner).push(job);
            true
        });
        (host, jobs)
    }

    /// A host that runs jobs on a thread of its own and counts how many it was given and how many have finished.
    fn counted() -> (UiHost, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let (given, finished) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (count_given, count_finished) = (Arc::clone(&given), Arc::clone(&finished));
        let thread = ui_thread();
        let host: UiHost = Arc::new(move |job: UiJob| {
            count_given.fetch_add(1, Ordering::SeqCst);
            let count_finished = Arc::clone(&count_finished);
            thread(Box::new(move || {
                job();
                count_finished.fetch_add(1, Ordering::SeqCst);
            }))
        });
        (host, given, finished)
    }

    /// Waits, without ticking, until `done` says so, at most two seconds.
    fn wait_for(mut done: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(2) {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        false
    }

    #[test]
    fn a_provider_that_holds_nothing_is_not_woken_by_the_clock() {
        let slots = ProviderSlots::new();
        let mut ui = slots.ui_handle();
        let (host, given, finished) = counted();
        slots.set_ui(host, || Box::new(plain(640, 360))).expect("free");
        assert!(
            wait_for(|| finished.load(Ordering::SeqCst) == 1),
            "the job that installs it runs"
        );
        let at_rest = given.load(Ordering::SeqCst);
        for step in 0..200 {
            ui.tick(Tick::new(step * 50));
        }
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(
            given.load(Ordering::SeqCst),
            at_rest,
            "200 ticks of an idle session post no job to the provider's thread"
        );

        // The provider has a request: the clock reaches it, so its arm delay and its deadline can run.
        submit(&mut ui, 1, 60_000, Tick::new(10_000)).expect("held");
        assert!(wait_for(|| ui.active_request() == Some(RequestId::new(1))));
        let quiet = || finished.load(Ordering::SeqCst) == given.load(Ordering::SeqCst);
        assert!(wait_for(quiet));
        let before = given.load(Ordering::SeqCst);
        ui.tick(Tick::new(10_050));
        assert_eq!(given.load(Ordering::SeqCst), before + 1, "a held request is ticked");

        // The request ends and the provider says it shows nothing: ticks stop again.
        assert!(ui.cancel(RequestId::new(1)));
        assert!(wait_for(quiet));
        assert!(
            wait_for(|| !ui.0.lock().provider_has_work()),
            "the provider reports no open dialog once the cancel ran"
        );
        let settled = given.load(Ordering::SeqCst);
        for step in 0..200 {
            ui.tick(Tick::new(20_000 + step * 50));
        }
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(
            given.load(Ordering::SeqCst),
            settled,
            "an idle provider is left alone again"
        );
    }

    #[test]
    fn with_no_provider_every_request_is_refused_no_ui_and_nothing_is_held() {
        let slots = ProviderSlots::new();
        let mut ui = slots.ui_handle();
        assert_eq!(submit(&mut ui, 1, 1_000, Tick::ZERO), Err(PortalError::NoUi));
        assert_eq!(ui.active_request(), None);
        assert_eq!(ui.waiting(), 0);
        assert!(ui.take_frame().is_none());
        assert!(ui.take_outcomes().is_empty());
        assert!(!ui.cancel(RequestId::new(1)));
        assert!(!ui.update(RequestId::new(1), consent()));
    }

    #[test]
    fn the_provider_runs_on_its_own_thread_and_answers_by_message() {
        let slots = ProviderSlots::new();
        let mut ui = slots.ui_handle();
        let compositor = std::thread::current().id();
        let seen = Arc::new(Mutex::new(None));
        let record = Arc::clone(&seen);
        let host = ui_thread();
        let probe: UiHost = Arc::new(move |job: UiJob| {
            let record = Arc::clone(&record);
            host(Box::new(move || {
                *record.lock().unwrap_or_else(PoisonError::into_inner) = Some(std::thread::current().id());
                job();
            }))
        });
        slots.set_ui(probe, || Box::new(plain(640, 360))).expect("free");
        assert_eq!(submit(&mut ui, 1, 60_000, Tick::ZERO), Ok(SubmitOutcome::Started));
        assert!(until(&mut ui, Tick::ZERO, |ui| ui.active_request().is_some()));
        let ran = seen.lock().unwrap_or_else(PoisonError::into_inner).expect("a job ran");
        assert_ne!(ran, compositor, "no provider call on the compositor's thread");
        assert!(
            until(&mut ui, Tick::ZERO, |ui| ui.take_frame().is_some()),
            "the picture arrives"
        );
        ui.tick(Tick::new(1_000));
        ui.key(ScreenKey::Tab, false);
        ui.key(ScreenKey::Enter, false);
        let mut settled = Vec::new();
        assert!(until(&mut ui, Tick::new(1_000), |ui| {
            settled.extend(ui.take_outcomes());
            !settled.is_empty()
        }));
        assert_eq!(settled, vec![(RequestId::new(1), Verdict::Handled(Grant::Allowed))]);
    }

    #[test]
    fn a_hung_host_never_stops_the_caller_and_its_requests_are_refused_at_their_deadline() {
        let slots = ProviderSlots::new();
        let mut ui = slots.ui_handle();
        let (host, jobs) = hung();
        slots.set_ui(host, || Box::new(plain(640, 360))).expect("free");
        let started = Instant::now();
        assert_eq!(submit(&mut ui, 1, 300, Tick::ZERO), Ok(SubmitOutcome::Started));
        ui.key(ScreenKey::Enter, false);
        ui.tick(Tick::new(300 + GRACE_MS - 1));
        assert!(ui.take_outcomes().is_empty(), "still within its deadline");
        assert_eq!(ui.active_request(), None, "nothing is shown");
        ui.tick(Tick::new(300 + GRACE_MS));
        assert_eq!(
            ui.take_outcomes(),
            vec![(RequestId::new(1), Verdict::Error(PortalError::ProviderFailed))],
            "refused, never granted"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "no call waited for the host"
        );
        assert_eq!(
            jobs.lock().unwrap_or_else(PoisonError::into_inner).len(),
            1,
            "one job waits, not one per call"
        );
        ui.set_locked(true);
        assert_eq!(submit(&mut ui, 2, 300, Tick::new(5_000)), Err(PortalError::Locked));
    }

    #[test]
    fn a_host_that_answers_late_cannot_grant_a_refused_request() {
        let slots = ProviderSlots::new();
        let mut ui = slots.ui_handle();
        let (host, jobs) = hung();
        slots.set_ui(host, || Box::new(plain(640, 360))).expect("free");
        submit(&mut ui, 1, 300, Tick::ZERO).expect("held");
        ui.tick(Tick::new(300 + GRACE_MS));
        assert_eq!(ui.take_outcomes().len(), 1);
        // The host wakes up and runs everything it was given: the late answer finds nothing held.
        for job in std::mem::take(&mut *jobs.lock().unwrap_or_else(PoisonError::into_inner)) {
            job();
        }
        ui.tick(Tick::new(2_000));
        ui.key(ScreenKey::Tab, false);
        ui.key(ScreenKey::Enter, false);
        for job in std::mem::take(&mut *jobs.lock().unwrap_or_else(PoisonError::into_inner)) {
            job();
        }
        assert!(
            ui.take_outcomes().is_empty(),
            "a refused request is never answered again"
        );
        assert_eq!(ui.active_request(), None, "nor shown");
    }

    #[test]
    fn a_lock_refuses_everything_held_whatever_the_provider_does() {
        let slots = ProviderSlots::new();
        let mut ui = slots.ui_handle();
        let (host, _jobs) = hung();
        slots.set_ui(host, || Box::new(plain(640, 360))).expect("free");
        submit(&mut ui, 1, 60_000, Tick::ZERO).expect("held");
        ui.submit(
            RequestId::new(2),
            "keyring",
            Interface::Secret,
            Dialog::Passphrase(Passphrase::keyring("Unlock", "", "")),
            60_000,
            Tick::ZERO,
        )
        .expect("held");
        ui.set_locked(true);
        assert_eq!(
            ui.take_outcomes(),
            vec![
                (RequestId::new(1), Verdict::Error(PortalError::Locked)),
                (RequestId::new(2), Verdict::Error(PortalError::Locked)),
            ]
        );
    }

    #[test]
    fn a_provider_that_ends_settles_what_it_held_no_ui_and_the_next_request_is_refused() {
        let slots = ProviderSlots::new();
        let mut ui = slots.ui_handle();
        let (host, _jobs) = hung();
        let id = slots.set_ui(host, || Box::new(plain(640, 360))).expect("free");
        submit(&mut ui, 7, 60_000, Tick::ZERO).expect("held");
        assert!(slots.remove(id));
        assert_eq!(
            ui.take_outcomes(),
            vec![(RequestId::new(7), Verdict::Error(PortalError::NoUi))]
        );
        assert!(ui.take_outcomes().is_empty(), "a verdict is taken once");
        assert_eq!(submit(&mut ui, 8, 60_000, Tick::ZERO), Err(PortalError::NoUi));
    }

    #[test]
    fn a_provider_registered_later_is_given_what_the_session_already_set() {
        let slots = ProviderSlots::new();
        let mut ui = slots.ui_handle();
        ui.set_scheme(DialogScheme::Light);
        ui.set_locked(true);
        slots.set_ui(ui_thread(), || Box::new(plain(640, 360))).expect("free");
        assert_eq!(submit(&mut ui, 1, 60_000, Tick::ZERO), Err(PortalError::Locked));
        ui.set_locked(false);
        assert_eq!(submit(&mut ui, 2, 60_000, Tick::ZERO), Ok(SubmitOutcome::Started));
        assert!(until(&mut ui, Tick::ZERO, |ui| ui.active_request() == Some(RequestId::new(2))));
    }
}
