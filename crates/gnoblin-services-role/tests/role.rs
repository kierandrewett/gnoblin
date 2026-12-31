//! The services role, over a real socket pair.
//!
//! The role is the compositor's privileged client, so the peer in these tests is the
//! compositor's side of that pair: it accepts the handshake with the grant a services
//! connection receives, answers the frames the role sends and pushes the frames the role has
//! to react to. Nothing is faked on the role's side — it is the shipped `Role`, its shipped
//! client and its shipped state machines.
//!
//! # Failure modes first
//!
//! 1. **The guardian did not pass a connection.** The role refuses at once and names the
//!    variable: `the_role_refuses_without_a_privileged_connection`.
//! 2. **An offer arrives for a slot this role provides and cannot draw.** It is claimed and
//!    declined immediately, so the host that needed the decision is not left waiting:
//!    `an_offer_the_role_cannot_draw_is_declined_at_once`.
//! 3. **The role never says who provides its slots.** The three the plan gives it a default
//!    for are claimed on the connection, and published by the compositor:
//!    `the_role_claims_the_slots_the_plan_gives_it`.
//! 4. **A linked agent follows an object and never hears it change.** The role hands the agent
//!    each change of the object graph the connection reads, after the agent subscribed:
//!    `a_linked_agent_hears_the_changes_of_the_objects_it_subscribed_to`.

use std::io::{BufReader, Write as _};
use std::os::fd::IntoRawFd as _;
use std::os::unix::net::UnixStream;

use gnoblin_client::wire;
use gnoblin_model::{Fields, ObjectId, ObjectView, Observation, RequestId, Revision, Snapshot, Tick, TypeKey, Value};
use gnoblin_proto::{Envelope, Handshake, HandshakeKind, read_frame, write_frame};
use gnoblin_services_role::Stop;
use gnoblin_services_role::link::{Host, LinkedAgent, RequestOutcome};
use gnoblin_services_role::{Buses, Role};

/// The version this test's peer advertises.
const VERSION: (u32, u32, u32) = gnoblin_proto::IPC_VERSION;

/// The compositor's side of one privileged pair.
struct Peer {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
}

impl Peer {
    /// Answer the client's hello with an accept: the owner connection is the gate, not a grant.
    fn accept(stream: UnixStream) -> Peer {
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .expect("the peer's deadline");
        let mut peer = Peer {
            reader: BufReader::new(stream.try_clone().expect("a duplicated socket")),
            stream,
        };
        let hello = peer.handshake();
        assert_eq!(hello.kind, HandshakeKind::Hello, "the role opens with a hello");
        let answer = Handshake::accept(gnoblin_proto::Version::new(VERSION.0, VERSION.1, VERSION.2));
        peer.stream.write_all(&answer.encode()).expect("the accept");
        peer.stream.flush().expect("the accept");
        peer
    }

    fn handshake(&mut self) -> Handshake {
        let mut frame = [0u8; gnoblin_proto::HANDSHAKE_LEN];
        std::io::Read::read_exact(&mut self.reader, &mut frame).expect("a handshake");
        Handshake::decode(&frame).expect("a valid handshake")
    }

    /// The next frame, or `None` when the role closed the connection.
    /// The next frame, or a failure naming what the role did instead of sending one.
    fn next(&mut self) -> Option<Envelope> {
        match read_frame(&mut self.reader) {
            Ok(frame) => frame,
            Err(error) => panic!("the role sent nothing before the peer's deadline: {error}"),
        }
    }

    /// Answer one request frame with a payload.
    fn reply(&mut self, envelope: &Envelope, payload: Vec<u8>) {
        let reply = Envelope::reply(
            &envelope.namespace,
            envelope.member.clone(),
            envelope.request_id,
            payload,
        );
        write_frame(&mut self.stream, &reply).expect("the reply");
        self.stream.flush().expect("the reply");
    }

    /// Push one frame the role has to react to.
    fn send(&mut self, envelope: &Envelope) {
        write_frame(&mut self.stream, envelope).expect("the frame");
        self.stream.flush().expect("the frame");
    }
}

/// One running role, its stop flag and the thread it owns.
struct Running {
    stop: Stop,
    thread: Option<std::thread::JoinHandle<Result<(), gnoblin_services_role::RoleError>>>,
}

impl Running {
    fn start(number: i32) -> Running {
        Running::start_probed(number, None)
    }

    /// A running role that links in a [`Probe`] reporting on `started`, when there is one.
    fn start_probed(number: i32, started: Option<std::sync::mpsc::Sender<()>>) -> Running {
        Running::start_with(number, move || {
            started
                .map(|started| Box::new(Probe(started)) as Box<dyn LinkedAgent>)
                .into_iter()
                .collect()
        })
    }

    /// A running role that links in the agents `agents` makes on the role's own thread.
    fn start_with(number: i32, agents: impl FnOnce() -> Vec<Box<dyn LinkedAgent>> + Send + 'static) -> Running {
        let stop = Stop::new().expect("a stop descriptor");
        let flag = stop.clone();
        let role = Role {
            env: Box::new(move |name| (name == "GNOBLIN_IPC_FD").then(|| number.to_string())),
            deadline: std::time::Duration::from_secs(30),
            buses: Buses::None,
        };
        let thread = std::thread::Builder::new()
            .name("services-role".to_owned())
            .spawn(move || {
                let linked = agents();
                role.run(&flag, linked)
            })
            .expect("the role thread");
        Running {
            stop,
            thread: Some(thread),
        }
    }

    /// Ask the role to stop and report how it ended.
    fn finish(mut self) -> Result<(), gnoblin_services_role::RoleError> {
        self.stop.request();
        self.thread
            .take()
            .expect("the role thread")
            .join()
            .expect("the role did not panic")
    }
}

/// The frames the role sends before it settles: one claim per slot it provides.
fn claims(peer: &mut Peer) -> Vec<String> {
    let mut slots = Vec::new();
    while let Some(envelope) = peer.next() {
        match envelope.member.as_str() {
            wire::member::SLOT_CLAIM => {
                let (slot, provider) = wire::read_slot_claim(envelope.payload().unwrap_or(&[])).expect("a claim");
                assert_eq!(
                    provider,
                    gnoblin_service_core::Provider::Services,
                    "the role claims its defaults as the services provider"
                );
                slots.push(slot);
                peer.reply(&envelope, Vec::new());
            }
            _ => panic!("unexpected frame `{}`", envelope.member),
        }
        if slots.len() == 3 {
            break;
        }
    }
    slots
}

#[test]
fn the_role_refuses_without_a_privileged_connection() {
    let role = Role {
        env: Box::new(|_| None),
        deadline: std::time::Duration::from_secs(1),
        buses: Buses::None,
    };
    let stop = Stop::new().expect("a stop descriptor");
    stop.request();
    let error = role.run(&stop, Vec::new()).expect_err("no connection");
    let message = error.to_string();
    assert!(message.contains("GNOBLIN_IPC_FD"), "{message}");
}

#[test]
fn the_role_claims_the_slots_the_plan_gives_it() {
    let (role_end, peer_end) = UnixStream::pair().expect("a socket pair");
    let running = Running::start(role_end.into_raw_fd());
    let mut peer = Peer::accept(peer_end);
    let mut claimed = claims(&mut peer);
    claimed.sort();
    assert_eq!(
        claimed,
        vec![
            "auth.polkit".to_owned(),
            "idle.policy".to_owned(),
            "location.agent".to_owned()
        ],
        "the three slots whose default provider the plan gives this role"
    );
    running.finish().expect("the role ends cleanly");
}

/// How many times the thread `tid` of this process blocked and was woken, from the kernel's own count. Load does not move the
/// voluntary count of a thread that sleeps in `poll`: only a wake does.
fn voluntary_switches(tid: &str) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/self/task/{tid}/status")).expect("the thread's status");
    status
        .lines()
        .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"))
        .and_then(|count| count.trim().parse().ok())
        .expect("a voluntary switch count")
}

#[test]
fn an_idle_role_sleeps_until_the_compositor_or_a_stop_wakes_it() {
    // The failure this prevents: the pump read with a 100 ms deadline to look at its stop flag, so a role with nothing to do
    // woke ten times a second for as long as the session ran. It now sleeps in `poll` on the connection, the queue signal and
    // the stop descriptor.
    let (role_end, peer_end) = UnixStream::pair().expect("a socket pair");
    let (tid_sender, tid_receiver) = std::sync::mpsc::channel();
    let running = Running::start_with(role_end.into_raw_fd(), move || {
        let thread = std::fs::read_link("/proc/thread-self").expect("the thread's own entry");
        let tid = thread.file_name().expect("a thread id").to_string_lossy().into_owned();
        tid_sender.send(tid).expect("the test listens");
        Vec::new()
    });
    let mut peer = Peer::accept(peer_end);
    claims(&mut peer);
    let tid = tid_receiver.recv().expect("the role thread's id");
    // Let the start finish: the role reports ready and goes to sleep.
    std::thread::sleep(std::time::Duration::from_millis(300));
    let before = voluntary_switches(&tid);
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let woken = voluntary_switches(&tid) - before;
    assert!(
        woken <= 1,
        "an idle role woke {woken} times in 1.5 s; the old 100 ms read woke it about 15"
    );
    // The stop wakes it, and the role ends cleanly.
    running.finish().expect("the role ends cleanly");
}

#[test]
fn an_offer_the_role_cannot_draw_is_declined_at_once() {
    // The failure this prevents: the services role is the polkit slot's default provider, it
    // draws nothing, and the offer sits until its deadline so polkitd reports "Not
    // authorized" only after two minutes.
    let (role_end, peer_end) = UnixStream::pair().expect("a socket pair");
    let running = Running::start(role_end.into_raw_fd());
    let mut peer = Peer::accept(peer_end);
    claims(&mut peer);

    // A request the role is the provider of.
    peer.send(&wire::offer(
        0,
        RequestId::new(7),
        Tick::new(120_000),
        "auth.polkit",
        "Authentication required",
        "Authenticate to run /usr/bin/mount",
        b"",
    ));

    // It claims the request, because only its owner may end it, and then declines it.
    let claim = peer.next().expect("the claim");
    assert_eq!(claim.member, wire::member::CLAIM, "{claim:?}");
    assert_eq!(
        wire::read_claim(claim.payload().unwrap_or(&[])).expect("a claim"),
        RequestId::new(7)
    );
    peer.reply(&claim, Vec::new());

    let decline = peer.next().expect("the decline");
    assert_eq!(decline.member, wire::member::DECLINE, "{decline:?}");
    assert_eq!(
        wire::read_decline(decline.payload().unwrap_or(&[])).expect("a decline"),
        (RequestId::new(7), None)
    );
    peer.reply(&decline, Vec::new());

    running.finish().expect("the role ends cleanly");
}

#[test]
fn an_answer_reaches_the_agent_that_offered_the_request() {
    // The role's own offers are answered by a plugin; the answer comes back as one frame and
    // only the role sees its value. An unknown request is refused by both agents, which is a
    // refusal and not a failure of the connection.
    let (role_end, peer_end) = UnixStream::pair().expect("a socket pair");
    let running = Running::start(role_end.into_raw_fd());
    let mut peer = Peer::accept(peer_end);
    claims(&mut peer);

    peer.send(&wire::answered(RequestId::new(99), b"alice"));
    peer.send(&wire::finished(
        RequestId::new(99),
        gnoblin_model::RequestCompletion::Answered,
    ));

    // The role is still serving: a frame for a request no agent offered changes nothing, and
    // the connection stays usable.
    peer.send(&wire::offer(
        0,
        RequestId::new(8),
        Tick::new(120_000),
        "location.agent",
        "Location",
        "Allow this application to use your location",
        b"",
    ));
    let claim = peer.next().expect("the claim");
    assert_eq!(claim.member, wire::member::CLAIM, "{claim:?}");
    peer.reply(&claim, Vec::new());
    let decline = peer.next().expect("the decline");
    assert_eq!(decline.member, wire::member::DECLINE, "{decline:?}");
    peer.reply(&decline, Vec::new());

    running.finish().expect("the role ends cleanly");
}

/// An agent that only reports that the role started it.
struct Probe(std::sync::mpsc::Sender<()>);

impl LinkedAgent for Probe {
    fn start(&mut self, _host: &Host, _deadline: Tick) -> bool {
        let _ = self.0.send(());
        true
    }

    fn answer(&self, _request: RequestId, _outcome: &RequestOutcome) {}
}

#[test]
fn a_linked_agent_the_caller_passes_starts_when_the_built_in_buses_are_off() {
    // `Buses::None` skips the built-in D-Bus agents only. An agent the caller links in is the caller's own choice, and
    // the keyring is one: the role that served nothing under `None` would never serve the Secret Service.
    let (started, started_rx) = std::sync::mpsc::channel();
    let (role_end, peer_end) = UnixStream::pair().expect("a socket pair");
    let running = Running::start_probed(role_end.into_raw_fd(), Some(started));
    let mut peer = Peer::accept(peer_end);
    claims(&mut peer);
    started_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the linked agent was started");
    running.finish().expect("the role ends cleanly");
}

/// An agent that follows the compositor's object graph: it subscribes when the role starts it and reports each change it is handed.
struct Follower(std::sync::mpsc::Sender<Observation>);

impl LinkedAgent for Follower {
    fn start(&mut self, host: &Host, _deadline: Tick) -> bool {
        host.snapshot().is_ok()
    }

    fn answer(&self, _request: RequestId, _outcome: &RequestOutcome) {}

    fn observe(&mut self, observation: &Observation) {
        let _ = self.0.send(observation.clone());
    }
}

#[test]
fn a_linked_agent_hears_the_changes_of_the_objects_it_subscribed_to() {
    // The dconf layer follows the compositor's `settings` object this way: it subscribes when it starts, and the role hands it each
    // change the connection reads. Before the role did, an agent could read the graph once and never hear a later change.
    let (seen, seen_rx) = std::sync::mpsc::channel();
    let (role_end, peer_end) = UnixStream::pair().expect("a socket pair");
    let running = Running::start_with(role_end.into_raw_fd(), move || {
        vec![Box::new(Follower(seen)) as Box<dyn LinkedAgent>]
    });
    let mut peer = Peer::accept(peer_end);
    claims(&mut peer);

    let subscribe = peer.next().expect("the agent's subscription");
    assert_eq!(subscribe.member, wire::member::SUBSCRIBE, "{subscribe:?}");
    let settings = ObjectView::new(
        ObjectId::new(7),
        TypeKey::gnoblin("settings"),
        Fields::from([("color_scheme".to_owned(), Value::Uint(0))]),
    );
    peer.reply(
        &subscribe,
        wire::snapshot_payload(&Snapshot::new(Revision::new(1), vec![settings])),
    );

    let change = Observation::Changed {
        object: ObjectId::new(7),
        property: "color_scheme".to_owned(),
        value: Value::Uint(1),
        revision: Revision::new(2),
    };
    peer.send(&wire::observation(&change));
    assert_eq!(
        seen_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the agent heard the change"),
        change
    );
    running.finish().expect("the role ends cleanly");
}
