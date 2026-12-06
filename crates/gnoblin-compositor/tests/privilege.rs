//! The privileged connection: what the owner's connection may call, and what the socket never does.
//!
//! Design/rust-compositor.md, "One IPC": the runtime and services connect over an inherited
//! file descriptor, and that connection is the session owner's: it alone may commit
//! configuration, claim slots and answer requests. These tests drive that over a real
//! socket pair and a real socket: the role's end is a `UnixStream` the test holds, the
//! compositor's end is the same process's other half, and every client is the real client
//! library.
//!
//! # Failure modes first
//!
//! 1. **An owner connection is served every privileged member it calls.** Every connection
//!    the owner's uid makes is an owner connection, so it commits and reads the configuration:
//!    `the_owner_connection_is_served_the_privileged_members`. A connection from any other uid
//!    is refused `not-owner`, which the compositor's unit tests cover.
//! 2. **A request is offered to a slot nobody provides, and its host waits for the deadline.**
//!    The offer is refused with `no-provider` naming the slot, at once:
//!    `an_offer_to_a_slot_with_no_provider_is_refused`.
//! 3. **An offer never reaches the provider, or its answer never reaches the host.** The
//!    offer arrives with its proposition, the provider claims and answers, and only the host
//!    that offered it reads the answer:
//!    `a_plugin_claims_answers_and_the_answer_reaches_the_host`.
//! 4. **A configuration does not survive the connection that committed it.** The compositor
//!    keeps the last accepted document, so a new connection reads it back:
//!    `a_committed_configuration_outlives_the_connection`.
//! 5. **A claim nobody made is published anyway.** The session object carries `none` for a
//!    slot with no provider and `plugin` for the one a plugin claimed:
//!    `the_session_publishes_who_provides_each_slot`.

mod support;

use std::time::Duration;

use gnoblin_client::unix::UnixTransport;
use gnoblin_client::{Client, ClientError, Event, code};
use gnoblin_model::{Filter, Observation, Provider, Value};
use gnoblin_types::Version;

use support::{Session, TIMEOUT, wait_for};

/// The version this build serves.
fn version() -> Version {
    gnoblin_compositor::version()
}

/// A client on the ordinary socket.
fn socket_client(session: &Session) -> Client<UnixTransport> {
    Client::connect(
        UnixTransport::connect(session.socket()).expect("the session listens"),
        version(),
    )
    .expect("the handshake")
}

/// A client on a role's privileged end.
fn role_client(ends: &mut Vec<(String, std::os::unix::net::UnixStream)>, role: &str) -> Client<UnixTransport> {
    let index = ends
        .iter()
        .position(|(name, _)| name == role)
        .unwrap_or_else(|| panic!("no privileged end for {role}"));
    let (_, stream) = ends.remove(index);
    Client::connect(UnixTransport::from_stream(stream).expect("a transport"), version()).expect("the handshake")
}

/// The refusal a call produced, or a panic naming what happened instead.
#[track_caller]
fn refusal(error: ClientError) -> (String, String) {
    match error {
        ClientError::Refused { code, message, .. } => (code, message),
        other => panic!("expected a refusal, got {other}"),
    }
}

#[test]
fn the_owner_connection_is_served_the_privileged_members() {
    // The failure this prevents: the session owner's own connection is refused a privileged
    // member it calls, so its commit or read fails. Every connection the owner's uid makes is
    // an owner connection (`requires_owner`). The refusal of a connection from another uid is
    // the compositor's unit test `config_members_require_the_owner_connection`.
    let (session, _ends) = Session::start_privileged(&["plugin-host", "services"]);
    let mut client = socket_client(&session);
    let document = br#"{"input":{"repeat-delay":250}}"#.to_vec();
    assert_eq!(client.commit_config(&document).expect("the owner commits"), 1);
    assert_eq!(
        client.configuration().expect("the owner reads the configuration"),
        Some((1, document))
    );
    let listed = session.ctl(&["session", "list"]).ok();
    assert!(!listed.out.trim().is_empty(), "the session object is still served");
}

#[test]
fn an_offer_to_a_slot_with_no_provider_is_refused() {
    // `portal.ui` has no default provider and a host cannot offer it a request, so an offer for it must fail at
    // once: a prompt nobody will draw must not cost its host the whole deadline. (`prompt.secret` has no default
    // provider either, but the compositor's own dialog serves it: `tests/portal_provider.rs`.)
    let (session, mut ends) = Session::start_privileged(&["services"]);
    let mut services = role_client(&mut ends, "services");
    let started = std::time::Instant::now();
    let (code, message) = refusal(
        services
            .offer(
                "portal.ui",
                "Screenshot",
                "Share the screen?",
                b"",
                Duration::from_secs(60),
            )
            .expect_err("nobody provides the slot"),
    );
    assert_eq!(code, code::NO_PROVIDER, "{message}");
    assert!(message.contains("portal.ui"), "the slot is named: {message}");
    assert!(started.elapsed() < TIMEOUT / 2, "the refusal is immediate, not a wait");
    drop(session);
}

#[test]
fn a_plugin_claims_answers_and_the_answer_reaches_the_host() {
    let (session, mut ends) = Session::start_privileged(&["services"]);
    let mut services = role_client(&mut ends, "services");
    let mut plugin = socket_client(&session);

    // A plugin takes the slot over, which is the plan's claim rule.
    plugin
        .claim_slot("location.agent", Provider::Plugin)
        .expect("a plugin may claim the slot");

    let request = services
        .offer(
            "location.agent",
            "Authentication required",
            "Authenticate to run /usr/bin/mount",
            b"",
            Duration::from_secs(30),
        )
        .expect("the slot has a provider");

    // The offer carries the proposition: a provider that had to ask what the request is
    // about could not draw anything.
    let Event::RequestOffered {
        request: offered,
        slot,
        title,
        message,
        ..
    } = plugin.next_event().expect("the offer arrives")
    else {
        panic!("the offer is the first event the provider sees");
    };
    assert_eq!(offered, request);
    assert_eq!(slot, "location.agent");
    assert_eq!(title, "Authentication required");
    assert_eq!(message, "Authenticate to run /usr/bin/mount");

    plugin.claim(request).expect("the first claim wins");
    plugin.answer(request, b"alice").expect("the provider answers");

    // The answer reaches the host that offered the request, and nothing else does: the
    // completion the provider and every subscriber can see carries no value.
    let mut answered = None;
    let mut finished = 0;
    for _ in 0..4 {
        match services.next_event().expect("the host is told how it ended") {
            Event::RequestAnswered { request: ended, answer } => {
                assert_eq!(ended, request);
                answered = Some(answer);
            }
            Event::RequestFinished { request: ended, .. } => {
                assert_eq!(ended, request);
                finished += 1;
            }
            other => panic!("unexpected event {other:?}"),
        }
        if answered.is_some() && finished > 0 {
            break;
        }
    }
    assert_eq!(
        answered.as_ref().map(|answer| answer.as_slice()),
        Some(&b"alice"[..]),
        "only the host reads the answer"
    );
}

#[test]
fn a_plugin_cannot_claim_the_polkit_slot_and_only_the_services_role_offers_it() {
    // The failure this prevents: a script claims `auth.polkit` and answers a polkit request itself, so a script
    // decides whether somebody authenticated. The compositor draws the dialog and runs polkit's helper; a plugin
    // watches it through `dialogs.observe`, and the only connection that offers the requests is the services role.
    let (session, mut ends) = Session::start_privileged(&["services"]);
    let mut services = role_client(&mut ends, "services");
    let mut plugin = socket_client(&session);

    let (denied, message) = refusal(
        plugin
            .claim_slot("auth.polkit", Provider::Plugin)
            .expect_err("a plugin may not claim auth.polkit"),
    );
    assert_eq!(denied, code::DENIED, "{message}");
    assert!(
        message.contains("dialogs.observe"),
        "the refusal says what to use instead: {message}"
    );

    let (denied, _) = refusal(
        plugin
            .offer("auth.polkit", "t", "m", b"", Duration::from_secs(30))
            .expect_err("a plugin may not offer an authentication"),
    );
    assert_eq!(denied, code::DENIED);
    let (denied, _) = refusal(
        services
            .offer("auth.polkit", "t", "m", b"", Duration::from_secs(30))
            .expect_err("the services role offers only once it has claimed the slot"),
    );
    assert_eq!(denied, code::DENIED);

    services
        .claim_slot("auth.polkit", Provider::Services)
        .expect("the services role claims its own slot");
    // A payload that is not the agent's is not one to authenticate: the request ends and nothing is answered.
    let request = services
        .offer(
            "auth.polkit",
            "action",
            "message",
            b"not a payload",
            Duration::from_secs(30),
        )
        .expect("the compositor takes the offer");
    match services.next_event().expect("the request ends") {
        Event::RequestFinished { request: ended, .. } => assert_eq!(ended, request),
        other => panic!("expected the request to end, got {other:?}"),
    }
    drop(session);
}

#[test]
fn a_restarted_runtime_is_served_on_a_fresh_pair() {
    // The failure this prevents: the runtime dies, the guardian starts a new one, and the
    // compositor refuses it because the role already connected. The guardian gives every spawn
    // its own socket pair, so the restarted runtime's handshake arrives on a stream the compositor
    // has never served. The role keeps the document it committed.
    let (session, mut ends) = Session::start_privileged(&["plugin-host"]);
    let document = br#"{"input":{"repeat-delay":250}}"#.to_vec();
    let (_role, stream) = ends.pop().expect("the runtime's end");

    let mut first =
        Client::connect(UnixTransport::from_stream(stream).expect("a transport"), version()).expect("the handshake");
    assert_eq!(first.commit_config(&document).expect("the commit"), 1);
    assert_eq!(
        first.configuration().expect("the configuration"),
        Some((1, document.clone()))
    );
    // The child dies: its end closes, and the compositor observes the stream ending.
    drop(first);
    let restarted = session.spawn_child("plugin-host");
    let mut again = Client::connect(UnixTransport::from_stream(restarted).expect("a transport"), version())
        .expect("the restarted runtime handshakes on its own pair");
    assert_eq!(
        again.configuration().expect("the configuration"),
        Some((1, document.clone())),
        "the compositor keeps the last document the runtime committed"
    );
    // The next commit is the second revision, not a restart of the count.
    assert_eq!(again.commit_config(&document).expect("the commit"), 2);
    assert_eq!(session.ctl(&["session", "list"]).ok().code, 0);
}

#[test]
fn the_session_publishes_who_provides_each_slot() {
    let (session, _ends) = Session::start_privileged(&["services"]);
    let mut plugin = socket_client(&session);
    plugin
        .claim_slot("location.agent", Provider::Plugin)
        .expect("a plugin may claim the slot");
    let snapshot = plugin.subscribe(Filter::All).expect("the snapshot");
    let session_object = snapshot
        .objects()
        .iter()
        .find(|view| view.ty().to_string() == "gnoblin.session")
        .unwrap_or_else(|| panic!("the session object is published: {snapshot:?}"));
    assert_eq!(
        session_object.property("slot_location_agent"),
        Some(&Value::Text("plugin".to_owned())),
        "the plugin that claimed the slot provides it"
    );
    assert_eq!(
        session_object.property("slot_prompt_secret"),
        Some(&Value::Text("none".to_owned())),
        "a slot nobody provides says so"
    );
}

#[test]
fn a_dropped_privileged_stream_does_not_wedge_the_control_thread() {
    // The compositor must not wait on a privileged stream that has ended: after the child's end
    // closes, ordinary clients are still answered and the successor child is served, both within
    // the deadline.
    let (session, mut ends) = Session::start_privileged(&["services"]);
    drop(role_client(&mut ends, "services"));
    wait_for("the session still answers after the stream ends", || {
        let mut client = socket_client(&session);
        client.subscribe(Filter::All).ok().map(|_| ())
    });
    let successor = session.spawn_child("services");
    let mut services = Client::connect(UnixTransport::from_stream(successor).expect("a transport"), version())
        .expect("the successor handshakes");
    services.subscribe(Filter::All).expect("the successor is served");
}

#[test]
fn each_spawn_is_served_on_its_own_pair() {
    // The guardian gives every spawn a fresh pair, so a second child is served while the first
    // child's end is still open. Nothing about the first child's stream is reused for the second.
    let (session, _ends) = Session::start_privileged(&["plugin-host"]);
    let document = br#"{"input":{"repeat-delay":250}}"#.to_vec();
    let first_stream = session.spawn_child("plugin-host");
    let mut first = Client::connect(
        UnixTransport::from_stream(first_stream).expect("a transport"),
        version(),
    )
    .expect("the first child handshakes");
    assert_eq!(first.commit_config(&document).expect("the commit"), 1);
    // The first child stays connected: the second spawn must not depend on it going away.
    let second_stream = session.spawn_child("plugin-host");
    let mut second = Client::connect(
        UnixTransport::from_stream(second_stream).expect("a transport"),
        version(),
    )
    .expect("the second child handshakes while the first is still open");
    assert_eq!(
        second.configuration().expect("the configuration"),
        Some((1, document.clone())),
        "the second child sees what the first committed"
    );
    assert_eq!(second.commit_config(&document).expect("the commit"), 2);
}

#[test]
fn stale_partial_bytes_never_reach_the_new_peer() {
    // A child that dies mid-frame leaves half a handshake on its own pair. The guardian never
    // hands that pair to the next child, so the next child starts from an empty stream: its
    // handshake succeeds and the session shows exactly what a fresh start shows.
    let (session, _ends) = Session::start_privileged(&["plugin-host"]);
    let mut dying = session.spawn_child("plugin-host");
    let frame = gnoblin_proto::Handshake::hello(version()).encode();
    {
        use std::io::Write as _;
        dying.write_all(&frame[..frame.len() / 2]).expect("half a handshake");
    }
    drop(dying);
    let fresh = session.spawn_child("plugin-host");
    let mut client = Client::connect(UnixTransport::from_stream(fresh).expect("a transport"), version())
        .expect("the new child handshakes with no stale bytes in front of it");
    assert_eq!(
        client.configuration().expect("the configuration"),
        None,
        "nothing was committed in this session"
    );
    let document = br#"{"input":{"repeat-delay":250}}"#.to_vec();
    assert_eq!(client.commit_config(&document).expect("the commit"), 1);
}

#[test]
fn the_owner_reload_with_no_session_owner_is_refused_by_name_and_commits_nothing() {
    // The failure this prevents: `config reload` hangs waiting for a session owner that is not
    // there, or writes the document itself. Reload asks the owner, so with none connected
    // it is refused and says so, and the configuration stays unset.
    let session = Session::start();
    let reload = session.ctl(&["config", "reload"]);
    assert_ne!(reload.code, 0, "a reload with no session owner must not succeed");
    assert!(
        reload.err.contains("no session owner is connected"),
        "the refusal says why: {}",
        reload.err
    );
    let mut client = socket_client(&session);
    assert_eq!(
        client.configuration().expect("the configuration"),
        None,
        "the refused reload committed nothing"
    );
}

#[test]
fn the_owner_reload_reaches_the_runtime_which_commits_the_answer() {
    // The failure this prevents: the reload is accepted but never reaches the runtime, or the
    // compositor commits on the runtime's behalf. The CLI's reload blocks until the runtime
    // answers, so it runs on its own thread while the runtime watches the session for the
    // request and commits.
    let (session, mut ends) = Session::start_privileged(&["plugin-host"]);
    let mut runtime = role_client(&mut ends, "plugin-host");
    runtime.subscribe(Filter::All).expect("the snapshot");

    let socket = session.socket().to_path_buf();
    let reload = std::thread::spawn(move || {
        let mut client =
            Client::connect(UnixTransport::connect(&socket).expect("listens"), version()).expect("the handshake");
        client.reload_config()
    });

    let generation = wait_for("a reload request reaches the runtime", || {
        loop {
            match runtime.next_event() {
                Ok(Event::Model(Observation::Signalled { signal, fields, .. })) if signal == "reload_requested" => {
                    return Some(fields);
                }
                Ok(_) => {}
                Err(_) => return None,
            }
        }
    });
    assert!(
        generation.contains_key("generation"),
        "the request names its generation"
    );

    let document = br#"{"input":{"repeat-delay":250}}"#.to_vec();
    assert_eq!(runtime.commit_config(&document).expect("the runtime's commit"), 1);
    assert_eq!(
        reload
            .join()
            .expect("the reload thread")
            .expect("the reload answered")
            .revision,
        1,
        "the CLI's reload is answered with the revision the runtime committed"
    );
}

#[test]
fn a_runtime_rejection_answers_the_owner_reload_and_leaves_the_document_in_force() {
    // The failure this prevents: a document the runtime refuses is still committed, or the
    // owner's reload reports success. The reject carries the runtime's diagnostic back to
    // the CLI, and the last accepted document is still the one in force.
    let (session, mut ends) = Session::start_privileged(&["plugin-host"]);
    let mut runtime = role_client(&mut ends, "plugin-host");
    runtime.subscribe(Filter::All).expect("the snapshot");

    let socket = session.socket().to_path_buf();
    let reload = std::thread::spawn(move || {
        let mut client =
            Client::connect(UnixTransport::connect(&socket).expect("listens"), version()).expect("the handshake");
        client.reload_config()
    });

    wait_for("a reload request reaches the runtime", || {
        loop {
            match runtime.next_event() {
                Ok(Event::Model(Observation::Signalled { signal, .. })) if signal == "reload_requested" => {
                    return Some(());
                }
                Ok(_) => {}
                Err(_) => return None,
            }
        }
    });
    runtime
        .reject_config("input.repeat-delay: expected a number")
        .expect("the rejection is recorded");

    let (code, message) = refusal(
        reload
            .join()
            .expect("the reload thread")
            .expect_err("a rejected reload is refused"),
    );
    assert_eq!(code, code::CONFIG_REJECTED);
    assert!(message.contains("expected a number"), "{message}");
    let mut client = socket_client(&session);
    assert_eq!(
        client.configuration().expect("the configuration"),
        None,
        "the rejected document was never committed"
    );
}
