//! The text field of the focused window as a plugin reads it, and the text a plugin types into it.
//!
//! Each test starts a headless session, maps a real Wayland client with a `zwp_text_input_v3`, and drives the seat node
//! through a plugin's tree connection: the seat's `text_input` and `caret_*` properties follow what the client asked, and
//! `commit_text` reaches the client as the string and the `done` an input method's commit would.

mod support;

use gnoblin_secret::SecretText;
use gnoblin_tree_client::tree_mirror::{MirrorChangeKind, MirrorValue, TreeIncoming, TxOp};
use support::ei::{focused_client, frame};
use support::plugin::{Driven, Plugin, set_double};
use support::{Client, Session};

/// The last value the plugin was told `key` of `node` has.
fn told(plugin: &Driven, node: u64, key: &str) -> Option<MirrorValue> {
    plugin
        .seen
        .iter()
        .filter_map(|message| match message {
            TreeIncoming::Changes { changes, .. } => Some(changes),
            _ => None,
        })
        .flatten()
        .filter(|change| change.kind == MirrorChangeKind::Set && change.node == node && change.key == key)
        .last()
        .and_then(|change| change.value.clone())
}

fn flag(plugin: &Driven, node: u64, key: &str) -> bool {
    matches!(told(plugin, node, key), Some(MirrorValue::Bool(true)))
}

fn number(plugin: &Driven, node: u64, key: &str) -> Option<f64> {
    match told(plugin, node, key) {
        Some(MirrorValue::Double(value)) => Some(value),
        _ => None,
    }
}

/// The plugin's `Seat.commit_text` call on `seat`, with `token` to hear the answer by.
fn commit_text(seat: u64, token: u64, text: &str) -> TxOp {
    TxOp::Call {
        node: seat,
        method: "commit_text".to_owned(),
        args: Vec::new(),
        token,
        text: SecretText::new(text),
    }
}

/// The answer to the call `token` named: its result and its error.
fn answer_of(plugin: &Driven, token: u64) -> Option<(String, String)> {
    plugin.seen.iter().find_map(|message| match message {
        TreeIncoming::Answer {
            token: answered,
            result,
            error,
        } if *answered == token => Some((String::from_utf8_lossy(result).into_owned(), error.clone())),
        _ => None,
    })
}

/// A mapped client with a text field it has enabled with its caret at (10, 20), 2 by 16, and a plugin attached.
fn typing(session: &Session) -> (Client, support::text::TextField, Plugin, u64) {
    let mut client = focused_client(session);
    let field = client.text_field();
    client.wait_text("enter", |app| app.text_enters >= 1);
    let mut plugin = Plugin::socket(session);
    let seat = plugin.run(|driven| {
        driven.attach();
        driven.node_of("seat").expect("the seat")
    });
    field.enable(&mut client, Some((10, 20, 2, 16)));
    (client, field, plugin, seat)
}

#[test]
fn a_plugin_reads_the_enabled_text_field_and_its_caret() {
    let session = Session::start();
    let (mut client, field, mut plugin, seat) = typing(&session);
    let (x, y, _, _) = frame(&session, "eis-test");

    plugin.run(move |driven| {
        driven.until("the text input and its caret", |driven| {
            flag(driven, seat, "text_input") && flag(driven, seat, "caret")
        });
        assert_eq!(number(driven, seat, "caret_x"), Some(f64::from(x) + 10.0));
        assert_eq!(number(driven, seat, "caret_y"), Some(f64::from(y) + 20.0));
        assert_eq!(number(driven, seat, "caret_width"), Some(2.0));
        assert_eq!(number(driven, seat, "caret_height"), Some(16.0));
    });

    // The text input moves its caret: the plugin hears the new place.
    field.move_caret(&mut client, (30, 60, 2, 16));
    plugin.run(move |driven| {
        driven.until("the caret to move", |driven| {
            number(driven, seat, "caret_y") == Some(f64::from(y) + 60.0)
        });
        assert_eq!(number(driven, seat, "caret_x"), Some(f64::from(x) + 30.0));
    });

    // An enable resets the caret: a text input that says nothing of it has none.
    field.enable(&mut client, None);
    plugin.run(move |driven| {
        driven.until("the caret to go", |driven| !flag(driven, seat, "caret"));
        assert!(flag(driven, seat, "text_input"), "the text input is still enabled");
    });

    field.disable(&mut client);
    plugin.run(move |driven| {
        driven.until("the text input to go", |driven| !flag(driven, seat, "text_input"));
    });
    plugin.finish();
    drop(session);
}

#[test]
fn a_caret_follows_its_window() {
    let session = Session::start();
    let (_client, _field, mut plugin, seat) = typing(&session);
    let window = plugin.run(|driven| driven.node_of("window").expect("the window"));
    let (x, _, _, _) = frame(&session, "eis-test");
    let moved = plugin.run(move |driven| {
        driven.until("the caret", |driven| flag(driven, seat, "caret"));
        driven.transact(&[set_double(window, "x", f64::from(x) + 100.0)])
    });
    assert!(moved.applied, "{moved:?}");
    plugin.run(move |driven| {
        driven.until("the caret to move with the window", |driven| {
            number(driven, seat, "caret_x") == Some(f64::from(x) + 110.0)
        });
    });
    plugin.finish();
    drop(session);
}

#[test]
fn a_plugin_commits_text_into_the_enabled_text_field() {
    let session = Session::start();
    let (mut client, field, mut plugin, seat) = typing(&session);
    plugin.run(move |driven| driven.until("the text input", |driven| flag(driven, seat, "text_input")));
    // A second commit: the serial the client expects is the number of commits it made.
    field.move_caret(&mut client, (30, 60, 2, 16));

    let reply = plugin.run(move |driven| {
        let reply = driven.transact(&[commit_text(seat, 7, "😀 é")]);
        driven.until("the answer", |driven| answer_of(driven, 7).is_some());
        assert_eq!(answer_of(driven, 7), Some(("ok".to_owned(), String::new())));
        reply
    });
    assert!(reply.applied, "{reply:?}");
    client.wait_text("the committed string", |app| !app.text_strings.is_empty());
    assert_eq!(client.text_strings(), ["😀 é".to_owned()]);
    assert_eq!(
        client.text_dones().last(),
        Some(&2),
        "done carries the client's two commits"
    );
    plugin.finish();
    drop(session);
}

#[test]
fn a_plugin_that_commits_text_with_no_text_field_is_refused_and_nothing_is_typed() {
    let session = Session::start();
    let (mut client, field, mut plugin, seat) = typing(&session);
    plugin.run(move |driven| driven.until("the text input", |driven| flag(driven, seat, "text_input")));
    field.disable(&mut client);
    plugin.run(move |driven| driven.until("the text input to go", |driven| !flag(driven, seat, "text_input")));

    plugin.run(move |driven| {
        driven.transact(&[commit_text(seat, 9, "x")]);
        driven.until("the answer", |driven| answer_of(driven, 9).is_some());
        assert_eq!(answer_of(driven, 9), Some((String::new(), "no-text-input".to_owned())));
    });
    client.roundtrip();
    assert!(client.text_strings().is_empty(), "{:?}", client.text_strings());

    // The session lock refuses it too, as it does a plugin's keys.
    field.enable(&mut client, Some((10, 20, 2, 16)));
    plugin.run(move |driven| driven.until("the text input", |driven| flag(driven, seat, "text_input")));
    let _locker = support::lock::lock(&session);
    plugin.run(move |driven| {
        driven.transact(&[commit_text(seat, 11, "x")]);
        driven.until("the answer", |driven| answer_of(driven, 11).is_some());
        assert_eq!(answer_of(driven, 11), Some((String::new(), "locked".to_owned())));
    });
    client.roundtrip();
    assert!(client.text_strings().is_empty(), "{:?}", client.text_strings());
    plugin.finish();
    drop(session);
}
