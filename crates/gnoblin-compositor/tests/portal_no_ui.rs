//! A session whose dialog provider is missing or hung refuses every portal dialog, and grants nothing.
//!
//! The dialogs are a provider's (the bundled `system-dialogs` plugin's; `portal_ui.rs` covers them end to end with the plain test
//! dialogs). A session that registered none has nothing to ask the user with, so a consent request must fail closed: the
//! requester is told `no-ui` and no dialog is ever shown or answered. A provider runs on its own host thread and is reached by
//! message, so one whose host hangs never answers: its request is refused `provider-failed` at its deadline, and the
//! compositor serves everything else meanwhile.

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use gnoblin_client::wire::{PortalRequest, VerifiedCaller, portal_key, portal_ui};
use gnoblin_compositor::providers::{GRACE_MS, ProviderSlots, UiHost};
use gnoblin_model::Fields;
use support::Session;

/// How long a test waits for a reply that must arrive.
const REPLY_WAIT: Duration = Duration::from_secs(5);

fn consent(interface: &str, timeout_ms: u64) -> PortalRequest {
    PortalRequest {
        interface: interface.to_owned(),
        caller: VerifiedCaller::new(0, "org.example.Requester"),
        prompt: "Share the screen?".to_owned(),
        timeout_ms,
        options: Fields::default(),
        parent_window: String::new(),
    }
}

#[test]
fn a_consent_request_is_refused_no_ui_by_a_session_with_no_provider() {
    let (session, _roles) = Session::start_privileged_configured(&[], support::core_only);
    let mut owner = session.wire();
    owner.set_read_timeout(REPLY_WAIT);

    for (request_id, interface) in [(1, "Screenshot"), (2, "ScreenCast"), (3, "RemoteDesktop")] {
        owner.send(&portal_ui(request_id, &consent(interface, 30_000)));
        let reply = owner.receive().expect("the refusal arrives before the deadline");
        assert_eq!(reply.request_id, request_id, "the reply answers the request sent");
        assert_eq!(
            reply.error_code(),
            Some("no-ui"),
            "{interface} needs a dialog nobody can draw"
        );
    }
    drop(session);
}

#[test]
fn a_consent_request_to_a_provider_whose_host_hangs_is_refused_and_the_compositor_goes_on() {
    // The provider's host takes every job and runs none, as a plugin host thread stuck in a callback does.
    let providers = ProviderSlots::new();
    let hung: UiHost = Arc::new(|job| {
        std::mem::forget(job);
        true
    });
    providers
        .set_ui(hung, || Box::new(gnoblin_dialog_api::testing::plain(1280, 800)))
        .expect("the slot is free");
    let (session, mut roles) = Session::start_privileged_configured(&["input"], move |config| {
        config.providers = providers;
    });
    let mut owner = session.wire();
    owner.set_read_timeout(REPLY_WAIT);
    let index = roles
        .iter()
        .position(|(role, _)| role == "input")
        .expect("the input role");
    let mut input = support::Wire::over(roles.remove(index).1);
    input.set_read_timeout(REPLY_WAIT);

    let timeout_ms = 300;
    let started = Instant::now();
    owner.send(&portal_ui(1, &consent("Screenshot", timeout_ms)));
    // A key for the dialog is answered at once: the compositor never waits for the provider.
    for (id, key) in [(10, "tab"), (11, "enter")] {
        input.send(&portal_key(id, key, false));
        let ack = input.receive().expect("the key is acknowledged");
        assert_eq!(ack.request_id, id);
        assert!(
            started.elapsed() < Duration::from_millis(timeout_ms),
            "no key waited for the hung provider"
        );
    }
    let reply = owner.receive().expect("the refusal arrives");
    assert_eq!(reply.request_id, 1);
    assert_eq!(reply.error_code(), Some("provider-failed"), "refused, never granted");
    // The compositor's clock counts whole milliseconds since it started, so the request's submission is stamped up to
    // one millisecond before it was read, and its deadline can pass that much early on this test's clock.
    let elapsed = started.elapsed();
    assert!(
        elapsed + Duration::from_millis(1) >= Duration::from_millis(timeout_ms + GRACE_MS),
        "refused at its deadline, not before: after {elapsed:?}"
    );
    drop(session);
}
