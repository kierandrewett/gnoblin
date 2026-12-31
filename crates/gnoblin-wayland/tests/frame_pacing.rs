//! How often a client that draws on its frame callbacks is answered, against the refresh of the output it is shown on.
//!
//! A toolkit commits a frame, asks for the callback of that commit, and draws the next frame when the callback arrives, so
//! the callbacks are the animation's pace. The test runs a real client over a real socket that does exactly that, and
//! reads the `time` each callback carries: the compositor's own stamp, taken when it answered, so the steps between them
//! are the compositor's pace and not a thread's wake-up. A busy machine makes a step longer and never shorter than the
//! compositor's pace, so the bounds do not depend on how fast the test's threads run.

use gnoblin_wayland_testkit::session;

use std::time::Duration;

use session::frame::{animate, steps};
use session::{Client, Session};

/// How long the headless backend's default mode (60 Hz) takes to refresh, in whole milliseconds.
const PERIOD_MS: u32 = 16;

#[test]
fn a_client_is_answered_once_a_refresh_on_an_output_nothing_shows() {
    let session = Session::start();
    session.run(move |session| {
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.example.animated", "Animated");
        let stamps = animate(&mut client, &window, Duration::from_secs(2));

        assert!(
            stamps.len() >= 5,
            "two seconds of drawing are answered at least 5 times: {}",
            stamps.len()
        );
        let mut steps = steps(&stamps);
        // Without the output's clock a client that draws on its callback is answered as fast as the loop turns, a step
        // of a millisecond or less.
        let fastest = steps.iter().min().copied().expect("steps");
        assert!(
            fastest >= PERIOD_MS,
            "no answer follows another by less than a refresh ({PERIOD_MS} ms): {fastest} ms in {steps:?}"
        );
        // And the answers keep to the refresh when the client keeps up: a quarter of the steps are within two refreshes.
        steps.sort_unstable();
        let quarter = steps[steps.len() / 4];
        assert!(
            quarter <= 2 * PERIOD_MS,
            "a quarter of the answers come within two refreshes: {quarter} ms in {steps:?}"
        );
    });
}
