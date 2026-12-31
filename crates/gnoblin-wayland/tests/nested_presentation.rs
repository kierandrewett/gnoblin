//! What a nested session does with the refresh rate and the presentation feedback of the host it is shown on.
//!
//! The host is this repository's compositor on its headless backend, whose output states the refresh rate a test gives it
//! (`mode=1920x1080@144`), and which answers a client's frame callback once a refresh and its presentation feedback with
//! the time and refresh period of the frame it showed. The nested session is the real [`Nested`] backend, alone and under
//! a whole compositor with a client of its own that draws on its frame callbacks as a toolkit does.
//!
//! | The test                                                         | What it holds                                                      |
//! | ---------------------------------------------------------------- | ------------------------------------------------------------------ |
//! | `a_frame_is_reported_with_the_hosts_time_refresh_and_sequence`   | the backend tells the host what the parent's feedback said         |
//! | `a_client_is_paced_and_told_by_the_hosts_refresh_on_software`    | a client of the nested session, drawing in software                |
//! | `a_client_is_paced_and_told_by_the_hosts_refresh_on_gles`        | the same, drawing with GLES                                        |

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use gnoblin_backend::nested::{Nested, NestedConfig};
use gnoblin_backend::render::renderer::RendererKind;
use gnoblin_backend::{Backend, BackendEvent};
use gnoblin_types::Size;
use gnoblin_wayland_testkit::session;
use gnoblin_wayland_testkit::stock;
use rustix::time::{ClockId, clock_gettime};
use session::frame::{Feedback, Stamps, Told, steps};
use session::{Client, Session as ChildSession};
use wayland_protocols::wp::presentation_time::client::wp_presentation;

mod nested_host;
use nested_host::{Probe, RED, Session, collect_until, draw_rendered, only_output, pump_until, window_owner};

/// The refresh rates the host is driven at, in hertz.
const RATES: [u32; 2] = [144, 50];

/// The reading of `CLOCK_MONOTONIC`, the clock the host stamps its feedback on.
fn monotonic_now() -> Duration {
    let now = clock_gettime(ClockId::Monotonic);
    Duration::new(
        u64::try_from(now.tv_sec).expect("a positive reading"),
        u32::try_from(now.tv_nsec).expect("a reading within a second"),
    )
}

/// The refresh period of `rate` hertz, as the host's feedback states it.
fn period(rate: u32) -> Duration {
    Duration::from_nanos(1_000_000_000_000 / u64::from(rate * 1000))
}

/// The host's mode: small, so a frame is cheap to compose and show even in a debug build on a busy machine, and the
/// steps between frames are the refresh and not the cost of drawing.
const HOST_MODE: &str = "800x600";

/// A nested session with a small window that draws with `kind`, or `None` when this machine cannot create that renderer.
fn connect_small(host: &nested_host::Handle, kind: RendererKind) -> Option<Nested> {
    let config = NestedConfig {
        renderer: kind.setting(),
        initial_size: Size::new(320, 240),
        ..NestedConfig::new(host.socket())
    };
    match Nested::connect(&config) {
        Ok(nested) => Some(nested),
        Err(gnoblin_backend::nested::NestedError::Render(error)) => {
            println!("skipping the nested {} test: {error}", kind.name());
            None
        }
        Err(other) => panic!("the session did not connect: {other}"),
    }
}

#[test]
fn a_frame_is_reported_with_the_hosts_time_refresh_and_sequence() {
    let session = Session::start();
    session.run(|host| {
        let mut nested = connect_small(host, RendererKind::Software).expect("the session connects");
        let mut probe = Probe::drawing(RED);
        draw_rendered(&mut nested, &mut probe);
        assert!(
            Backend::<Probe>::reports_presentation(&nested),
            "the host offers wp_presentation, so the session reports its frames' presentation"
        );
        for rate in RATES {
            host.control
                .output_apply(window_owner(host), &format!("mode={HOST_MODE}@{rate}"))
                .expect("the host answers")
                .expect("the host drives its output at that rate");
            collect_until(&mut nested, &mut probe, |events| {
                events.iter().any(
                    |event| matches!(event, BackendEvent::OutputResized { mode, .. } if mode.refresh_mhz == rate * 1000),
                )
            });
            assert_eq!(
                only_output(&nested).mode.refresh_mhz,
                rate * 1000,
                "the session's output states the rate of the host output its window is on"
            );

            // The frames drawn before the rate changed are answered while the host settles: read them first, so what is
            // measured below is the frames drawn at this rate.
            let settled = Instant::now() + Duration::from_millis(300);
            while Instant::now() < settled {
                nested.roundtrip().expect("the host answers a round trip");
                let _ = nested.dispatch(&mut probe);
                thread::sleep(Duration::from_millis(5));
            }
            // Frames are drawn one after the other, each when the host asked for it, and the host's answers are read as
            // they come: the host shows a frame after it answered the callback that asked for the next.
            probe.presentations.clear();
            let started = monotonic_now();
            // Enough frames that the first one's composition, which follows a rest, does not decide the mean step.
            let frames = 30;
            for _ in 0..frames {
                draw_rendered(&mut nested, &mut probe);
            }
            pump_until(&mut nested, &mut probe, |probe| probe.presentations.len() >= frames);
            let shown: Vec<_> = probe
                .presentations
                .iter()
                .map(|(_, shown)| shown.expect("a frame the host showed is not reported as discarded"))
                .collect();
            for presentation in &shown {
                assert_eq!(
                    presentation.refresh,
                    Some(period(rate)),
                    "the refresh period of the host's frame, at {rate} Hz"
                );
                assert!(presentation.vsync, "the host's frames are shown at a vertical blank");
                assert!(
                    presentation.time >= started && presentation.time <= monotonic_now(),
                    "the time of the host's frame, on the clock the session reads: {:?} not in [{started:?}, now]",
                    presentation.time
                );
            }
            for pair in shown.windows(2) {
                assert!(
                    pair[1].sequence > pair[0].sequence,
                    "the host's frame count rises from one frame to the next: {pair:?}"
                );
            }
            // The host stamps a frame after it composed it, so two steps differ by what the compositions cost; the mean
            // step is the host's pace, which is no faster than a refresh.
            let span = shown[shown.len() - 1].time - shown[0].time;
            let mean = span / u32::try_from(shown.len() - 1).expect("a few frames");
            assert!(
                mean >= period(rate).mul_f64(0.9),
                "the host answers a frame callback a refresh ({:?}) after the one before or later, on average: {mean:?}",
                period(rate)
            );
        }
    });
}

/// A client of a nested session whose host is driven at `rate` hertz draws on its frame callbacks for a while: its
/// callbacks come once a host refresh, and its presentation feedback says the host's refresh period and times that are
/// a refresh apart.
fn a_client_is_paced_and_told_by_the_hosts_refresh(kind: RendererKind, rate: u32) {
    let host_session = Session::start();
    host_session.run(move |host| {
        host.control
            .output_apply(window_owner(host), &format!("mode={HOST_MODE}@{rate}"))
            .expect("the host answers")
            .expect("the host drives its output at that rate");
        let Some(nested) = connect_small(host, kind) else {
            return;
        };
        let nested_session = ChildSession::start_with_backend(Box::new(nested));
        nested_session.run(move |nested| {
            let mut client = Client::connect(nested.socket());
            let presentation: wp_presentation::WpPresentation = client
                .globals
                .bind(&client.qh, 1..=2, ())
                .expect("the session advertises wp_presentation");
            let window = client.map_window("org.example.paced", "Paced");
            let stamps = Stamps::default();
            let told = Feedback::default();
            let end = Instant::now() + Duration::from_secs(3);
            while Instant::now() < end {
                let before = stamps.lock().expect("the lock is not poisoned").len();
                window.surface.frame(&client.qh, Arc::clone(&stamps));
                presentation.feedback(&window.surface, &client.qh, Arc::clone(&told));
                client.attach_buffer(&window.surface, 200, 150);
                client.wait_until("a frame callback", |_| {
                    stamps.lock().expect("the lock is not poisoned").len() > before
                });
            }
            // The host answers the last frames' feedback after their callbacks.
            thread::sleep(Duration::from_millis(300));
            client.roundtrip();

            let stamps = stamps.lock().expect("the lock is not poisoned").clone();
            assert!(stamps.len() >= 3, "three seconds of drawing are answered at least 3 times: {stamps:?}");
            let mut ordered = steps(&stamps);
            ordered.sort_unstable();
            println!(
                "{} session on a host at {rate} Hz: {} callbacks in 3 s, steps min {} median {} max {} ms",
                kind.name(),
                stamps.len(),
                ordered.first().copied().unwrap_or(0),
                ordered.get(ordered.len() / 2).copied().unwrap_or(0),
                ordered.last().copied().unwrap_or(0),
            );
            // The session answers its client when it describes a frame, which follows the host's frame callback by
            // whatever the session's own loop took, so a late answer is followed by a prompt one: the mean step is the
            // pace, and it is no faster than the host's refresh.
            let gaps = f64::from(u32::try_from(stamps.len() - 1).expect("a few callbacks"));
            let mean_ms = f64::from(stamps[stamps.len() - 1].wrapping_sub(stamps[0])) / gaps;
            let period_ms = period(rate).as_secs_f64() * 1000.0;
            assert!(
                mean_ms >= period_ms * 0.9,
                "the session answers its client once a host refresh ({period_ms:.1} ms at {rate} Hz) or slower on average: {mean_ms:.1} ms in {stamps:?}"
            );

            let heard = told.lock().expect("the lock is not poisoned").clone();
            let shown: Vec<_> = heard
                .iter()
                .filter_map(|told| match told {
                    Told::Presented {
                        nanos,
                        refresh_ns,
                        sequence,
                        flags,
                    } => Some((*nanos, *refresh_ns, *sequence, *flags)),
                    Told::Discarded => None,
                })
                .collect();
            assert!(shown.len() >= 3, "the client is told its frames were presented: {heard:?}");
            let nanos = u32::try_from(period(rate).as_nanos()).expect("a period in nanoseconds");
            for (_, refresh_ns, _, flags) in &shown {
                assert_eq!(*refresh_ns, nanos, "the host's refresh period, at {rate} Hz");
                assert_eq!(flags & 1, 1, "shown at a vertical blank: {flags:#b}");
            }
            for pair in shown.windows(2) {
                assert!(pair[1].2 > pair[0].2, "the host's frame count rises: {pair:?}");
            }
            // The host stamps a frame after it composed it, so two steps differ by what the compositions cost; the
            // mean step is the host's pace, which is no faster than a refresh.
            let span = shown[shown.len() - 1].0 - shown[0].0;
            let count = u64::try_from(shown.len() - 1).expect("a few frames");
            let mean = Duration::from_nanos(u64::try_from(span).expect("a span") / count);
            assert!(
                mean >= period(rate).mul_f64(0.9),
                "the host's frames come a refresh ({:?}) apart or more on average: {mean:?}",
                period(rate)
            );
        });
    });
}

#[test]
fn a_client_is_paced_and_told_by_the_hosts_refresh_on_software() {
    for rate in RATES {
        a_client_is_paced_and_told_by_the_hosts_refresh(RendererKind::Software, rate);
    }
}

#[test]
fn a_client_is_paced_and_told_by_the_hosts_refresh_on_gles() {
    for rate in RATES {
        a_client_is_paced_and_told_by_the_hosts_refresh(RendererKind::Gles, rate);
    }
}
