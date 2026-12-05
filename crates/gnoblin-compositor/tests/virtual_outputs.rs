//! `output.add`, `output.remove` and `output.list` against a real headless session: a virtual output added over the IPC is
//! connected, laid out and published as an `output` object with the size and scale it was asked for; removed, its object
//! closes; a number the session does not have and a size it cannot make are refused with their codes, and nothing changes.

mod support;

use gnoblin_client::unix::UnixTransport;
use gnoblin_client::{Client, ClientError, wire};
use support::{Session, wait_for};

/// The session owner's IPC connection.
#[track_caller]
fn owner(session: &Session) -> Client<UnixTransport> {
    Client::connect(
        UnixTransport::connect(session.socket()).expect("the session is listening"),
        gnoblin_compositor::version(),
    )
    .expect("the session accepts this build")
}

/// The code of a compositor refusal.
#[track_caller]
fn refusal_code<T: std::fmt::Debug>(outcome: Result<T, ClientError>) -> String {
    match outcome {
        Err(ClientError::Refused { code, .. }) => code,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// A numeric property of an output object, as `output get` prints it, once it reads.
#[track_caller]
fn number(session: &Session, object: u64, property: &str) -> Option<f64> {
    let value = session.ctl(&["output", "get", &object.to_string(), property]);
    value.out.trim().parse().ok()
}

#[test]
fn an_added_output_is_published_with_its_size_and_scale_and_closes_when_removed() {
    let session = Session::start();
    let mut ipc = owner(&session);
    let first = wait_for("the first output is listed", || {
        ipc.output_list()
            .expect("the list is served")
            .into_iter()
            .next()
            .filter(|row| row.object != 0)
    });
    assert_eq!(first.connector, "HEADLESS-1");

    let added = ipc
        .output_add(800, 600, 200)
        .expect("a headless session adds a virtual output");
    assert_ne!(added.number, first.number, "the new output has a number of its own");
    assert_eq!(added.connector, "HEADLESS-2");
    assert_eq!(added.object, 0, "its object is published on the next turn");

    let row = wait_for("the new output is listed with its object", || {
        ipc.output_list()
            .expect("the list is served")
            .into_iter()
            .find(|row| row.number == added.number && row.object != 0)
    });
    assert_eq!(row.connector, added.connector);
    // 800x600 pixels at scale 2 are 400x300 logical pixels: the output is laid out at what was asked.
    wait_for("the new output's logical size", || {
        (number(&session, row.object, "width") == Some(400.0) && number(&session, row.object, "height") == Some(300.0))
            .then_some(())
    });
    assert_eq!(number(&session, row.object, "scale"), Some(2.0));

    ipc.output_remove(added.number).expect("the virtual output is removed");
    wait_for("the removed output leaves the list", || {
        let rows = ipc.output_list().expect("the list is served");
        (rows.len() == 1 && rows[0].number == first.number).then_some(())
    });
    assert_eq!(
        refusal_code(ipc.output_remove(added.number)),
        wire::code::OUTPUT_UNKNOWN,
        "a removed output is unknown"
    );
    session.stop().expect("the session stops cleanly");
}

#[test]
fn a_size_or_scale_out_of_range_is_refused_and_adds_nothing() {
    let session = Session::start();
    let mut ipc = owner(&session);
    wait_for("the first output is listed", || {
        (ipc.output_list().expect("the list is served").len() == 1).then_some(())
    });
    for (width, height, percent) in [
        (0, 600, 100),
        (800, 0, 100),
        (9000, 600, 100),
        (800, 600, 10),
        (800, 600, 1000),
    ] {
        assert_eq!(
            refusal_code(ipc.output_add(width, height, percent)),
            "malformed",
            "{width}x{height} at {percent}%"
        );
    }
    // A turn later, still the one output.
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(ipc.output_list().expect("the list is served").len(), 1);
    session.stop().expect("the session stops cleanly");
}
