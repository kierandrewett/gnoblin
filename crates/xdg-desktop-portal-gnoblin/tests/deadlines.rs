//! The service loop expires a prompt at its deadline, and sleeps until then.
//!
//! The loop used to tick every 200 ms whether or not a prompt was waiting. It now sleeps until the earliest prompt deadline, and with
//! none waiting until a prompt is asked or a caller leaves the bus. These tests run the real loop on a private bus (see
//! `support::bus`) and pin what that must not cost: a prompt asked while the loop sleeps with nothing to wait for still expires at
//! its own deadline, and one asked while it sleeps on a later deadline expires at the earlier one.

mod support;

use std::time::{Duration, Instant};

use futures_channel::oneshot;
use gnoblin_types::{ClientId, RequestId};
use support::bounded;
use support::bus::Bus;
use xdg_desktop_portal_gnoblin::consent::{
    ConsentOutcome, Host, Interface, NewSession, Offer, Pending, PortalCapability, Prompt, Refusal,
};
use xdg_desktop_portal_gnoblin::{Backends, Portal};
use zbus::connection::Builder;

const BUS: &str = ":1.42";
/// A second caller: one caller has one prompt for a capability at a time, so the second session belongs to another.
const OTHER_BUS: &str = ":1.43";

/// The bus name that owns the session at `path`: the second session is the other caller's.
fn caller(path: &str) -> &'static str {
    if path == "/session/2" { OTHER_BUS } else { BUS }
}
const APP: &str = "org.example.Capture";
const LIFETIME_MS: u64 = 400;
/// How late past its deadline a prompt may be ended: the loop wakes at the deadline, so this is a loaded machine's scheduling.
const LATE: Duration = Duration::from_millis(150);
const LIMIT: Duration = Duration::from_secs(20);

/// A host that offers every prompt straight away and never draws anything.
struct FakeHost {
    next: u64,
}

impl Host for FakeHost {
    fn offer(&mut self, _prompt: &Prompt, _timeout: Duration) -> Result<Offer, Refusal> {
        let request = RequestId::new(self.next);
        self.next += 1;
        Ok(Offer {
            request,
            provider: ClientId::new(1),
        })
    }

    fn offer_secret(
        &mut self,
        _app_id: &str,
        _timeout: Duration,
    ) -> Result<oneshot::Receiver<Option<zeroize::Zeroizing<Vec<u8>>>>, Refusal> {
        Err(Refusal::NoProvider { slot: "secret.derive" })
    }

    fn withdraw(&mut self, _request: RequestId) {}
}

/// A portal on `bus` with a session ready to be asked about, under the path `n`.
async fn portal_with_session(bus: &Bus, paths: &[&str]) -> Portal {
    let connection = Builder::address(bus.address())
        .build()
        .await
        .expect("the portal connects to the private bus");
    let portal = Portal::new(
        connection,
        Box::new(FakeHost { next: 1 }),
        Backends::default(),
        LIFETIME_MS,
        true,
    );
    {
        let mut shared = portal.shared().lock().expect("the lock");
        for path in paths {
            shared
                .guard
                .create(NewSession {
                    bus_name: caller(path).to_owned(),
                    app_id: APP.to_owned(),
                    sandboxed: Some(true),
                    interface: Interface::ScreenCast,
                    path: (*path).to_owned(),
                })
                .expect("a fresh path creates a session");
            shared
                .guard
                .start(caller(path), path)
                .expect("a created session starts");
        }
    }
    portal
}

/// Asks one prompt of the session at `path` now.
fn ask(portal: &Portal, path: &str) -> oneshot::Receiver<ConsentOutcome> {
    let mut shared = portal.shared().lock().expect("the lock");
    let now = shared.now();
    match shared
        .guard
        .ask(now, caller(path), path, PortalCapability::Capture, "")
        .expect("an asked session is not refused")
    {
        Pending::Asked { answered, .. } => answered,
        Pending::AlreadyGranted => panic!("nothing is granted yet"),
    }
}

/// Runs the service loop of `portal` beside `body` until `body` is done.
async fn serving<T>(portal: &Portal, body: impl Future<Output = T>) -> T {
    let service = portal.clone();
    futures_lite::future::or(
        async {
            service.run().await;
            unreachable!("the service loop runs until the connection ends");
        },
        body,
    )
    .await
}

#[test]
fn a_prompt_asked_while_the_loop_sleeps_with_nothing_to_wait_for_expires_at_its_deadline() {
    bounded::within("a prompt expiring on a sleeping portal", LIMIT, || {
        let bus = Bus::start();
        zbus::block_on(async {
            let portal = portal_with_session(&bus, &["/session/1"]).await;
            let (outcome, took) = serving(&portal, async {
                // The loop has looked, found nothing waiting and gone to sleep with no deadline.
                async_io::Timer::after(Duration::from_millis(300)).await;
                let asked = Instant::now();
                let answered = ask(&portal, "/session/1");
                (answered.await, asked.elapsed())
            })
            .await;
            assert_eq!(outcome, Ok(ConsentOutcome::Expired));
            assert!(
                took >= Duration::from_millis(LIFETIME_MS - 20),
                "it expired early, at {took:?}"
            );
            assert!(
                took <= Duration::from_millis(LIFETIME_MS) + LATE,
                "it expired late, at {took:?}"
            );
        });
    });
}

#[test]
fn a_prompt_asked_while_the_loop_sleeps_on_a_later_deadline_expires_at_its_own() {
    bounded::within("a second prompt expiring before the first", LIMIT, || {
        let bus = Bus::start();
        zbus::block_on(async {
            let portal = portal_with_session(&bus, &["/session/1", "/session/2"]).await;
            let outcomes = serving(&portal, async {
                // The first prompt, with the whole lifetime to run, is what the loop sleeps on.
                let first = ask(&portal, "/session/1");
                async_io::Timer::after(Duration::from_millis(LIFETIME_MS / 2)).await;
                // The second is asked later and so ends later: both end at their own deadlines.
                let asked = Instant::now();
                let second = ask(&portal, "/session/2");
                let first = (first.await, asked.elapsed());
                let second = (second.await, asked.elapsed());
                (first, second)
            })
            .await;
            let ((first, first_at), (second, second_at)) = outcomes;
            assert_eq!(
                (first, second),
                (Ok(ConsentOutcome::Expired), Ok(ConsentOutcome::Expired))
            );
            // The first ended half a lifetime after the second was asked, the second a whole one.
            assert!(
                first_at <= Duration::from_millis(LIFETIME_MS / 2) + LATE,
                "the first prompt was late: {first_at:?}"
            );
            assert!(
                second_at >= Duration::from_millis(LIFETIME_MS - 20)
                    && second_at <= Duration::from_millis(LIFETIME_MS) + LATE,
                "the second prompt expired at {second_at:?}"
            );
        });
    });
}
