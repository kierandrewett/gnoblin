//! `infra/site/reference-src/wayland-protocols.md` lists the globals the compositor advertises, and this test is what keeps it true.
//!
//! A headless session is started, one client connects on the session socket and one inside an application sandbox, and
//! each reads the registry. The table in the document is parsed and compared with what the two registries said:
//!
//! - every global the session socket's client saw is in the table, at the version the compositor serves;
//! - every row of the table is advertised, unless its notes begin with `Conditional:`, which marks a global that only
//!   some sessions have (a GPU with a render node, an Xwayland, a tablet) and so is absent from a headless one;
//! - a row marked `Not sandboxed` is one the sandboxed client did not see, and a row marked `Everyone` is one it did.
//!
//! The Gnoblin-owned `gnoblin_*` globals are not part of the list: they are the session's own channels, and are left
//! out on both sides.
//!
//! When it fails, the message names the row to add, change or remove. Adding a global to the compositor without a row
//! here fails `every_advertised_global_is_documented`; the list cannot drift.

use gnoblin_wayland_testkit::session;

use std::collections::BTreeMap;
use std::path::Path;

use session::{Client, Session};

/// One row of the document's table.
#[derive(Debug)]
struct Row {
    version: u32,
    not_sandboxed: bool,
    conditional: bool,
}

/// The document's table, by interface name.
fn documented() -> BTreeMap<String, Row> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../infra/site/reference-src/wayland-protocols.md");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{} is readable: {error}", path.display()));
    let mut rows = BTreeMap::new();
    for line in text.lines().filter(|line| line.starts_with("| `")) {
        let cells: Vec<&str> = line.trim().trim_matches('|').split('|').map(str::trim).collect();
        assert!(cells.len() == 5, "a table row has five cells: {line}");
        let interface = cells[0].trim_matches('`').to_owned();
        let version: u32 = cells[1]
            .parse()
            .unwrap_or_else(|_| panic!("the version of {interface} is a number, not {:?}", cells[1]));
        let not_sandboxed = match cells[3] {
            "Not sandboxed" => true,
            "Everyone" => false,
            other => panic!("the access of {interface} is `Everyone` or `Not sandboxed`, not {other:?}"),
        };
        let row = Row {
            version,
            not_sandboxed,
            conditional: cells[4].starts_with("Conditional:"),
        };
        assert!(
            rows.insert(interface.clone(), row).is_none(),
            "{interface} is listed twice"
        );
    }
    assert!(!rows.is_empty(), "the document has a table of globals");
    rows
}

/// What a client's registry said, without the Gnoblin-owned globals.
fn advertised(client: &Client) -> BTreeMap<String, u32> {
    client
        .state
        .globals
        .iter()
        .filter(|(interface, _)| !interface.starts_with("gnoblin_"))
        .map(|(interface, version)| (interface.clone(), *version))
        .collect()
}

/// The two registries of a headless session: the session socket's and a sandboxed client's.
fn registries() -> (BTreeMap<String, u32>, BTreeMap<String, u32>) {
    let (sender, receiver) = std::sync::mpsc::channel();
    Session::start().run(move |session| {
        let session_socket = Client::connect(session.socket());
        let sandbox = session.connect_sandboxed();
        let (session_socket, sandboxed) = (advertised(&session_socket), advertised(&sandbox.client));
        // Captured unless the run says `--nocapture`, which is how the table in the document is written.
        for (interface, version) in &session_socket {
            let hidden = !sandboxed.contains_key(interface);
            println!(
                "REGISTRY {interface} {version} {}",
                if hidden { "Not sandboxed" } else { "Everyone" }
            );
        }
        sender.send((session_socket, sandboxed)).expect("the test is listening");
    });
    receiver.recv().expect("the session answered")
}

#[test]
fn every_advertised_global_is_documented() {
    let (session_socket, _) = registries();
    let table = documented();
    let missing: Vec<String> = session_socket
        .iter()
        .filter(|(interface, _)| !table.contains_key(*interface))
        .map(|(interface, version)| format!("{interface} (version {version})"))
        .collect();
    assert!(
        missing.is_empty(),
        "infra/site/reference-src/wayland-protocols.md lacks a row for: {}",
        missing.join(", ")
    );
}

#[test]
fn every_documented_global_is_advertised() {
    let table = documented();
    let (session_socket, _) = registries();
    let absent: Vec<&str> = table
        .iter()
        .filter(|(interface, row)| !row.conditional && !session_socket.contains_key(*interface))
        .map(|(interface, _)| interface.as_str())
        .collect();
    assert!(
        absent.is_empty(),
        "infra/site/reference-src/wayland-protocols.md lists globals the session does not advertise (mark them `Conditional:` if only \
         some sessions do): {}",
        absent.join(", ")
    );
}

#[test]
fn the_documented_versions_are_the_advertised_ones() {
    let table = documented();
    let (session_socket, _) = registries();
    let wrong: Vec<String> = table
        .iter()
        .filter_map(|(interface, row)| {
            let served = *session_socket.get(interface)?;
            (served != row.version).then(|| format!("{interface}: documented {}, advertised {served}", row.version))
        })
        .collect();
    assert!(wrong.is_empty(), "version drift: {}", wrong.join("; "));
}

#[test]
fn the_documented_access_is_the_advertised_access() {
    let table = documented();
    let (session_socket, sandboxed) = registries();
    let wrong: Vec<String> = table
        .iter()
        .filter(|(interface, _)| session_socket.contains_key(*interface))
        .filter_map(|(interface, row)| {
            let hidden = !sandboxed.contains_key(interface);
            (hidden != row.not_sandboxed).then(|| {
                format!(
                    "{interface}: documented {}, but a sandboxed client {} it",
                    if row.not_sandboxed { "Not sandboxed" } else { "Everyone" },
                    if hidden { "does not see" } else { "sees" }
                )
            })
        })
        .collect();
    assert!(wrong.is_empty(), "access drift: {}", wrong.join("; "));
}

#[test]
fn a_sandbox_sees_no_global_the_session_socket_does_not() {
    let (session_socket, sandboxed) = registries();
    let extra: Vec<&String> = sandboxed
        .keys()
        .filter(|interface| !session_socket.contains_key(*interface))
        .collect();
    assert!(
        extra.is_empty(),
        "the session socket must see everything a sandbox does: {extra:?}"
    );
}

#[test]
fn every_protocol_crate_global_is_advertised_at_the_version_it_declares() {
    let (session_socket, _) = registries();
    let mut wrong = Vec::new();
    for protocol in gnoblin_wayland_protocols::ALL {
        for interface in protocol.interfaces {
            match session_socket.get(interface.name) {
                Some(version) if *version == interface.version => {}
                Some(version) => wrong.push(format!(
                    "{} ({}): declares {}, advertises {version}",
                    interface.name, protocol.name, interface.version
                )),
                None => wrong.push(format!(
                    "{} ({}): declared but not advertised",
                    interface.name, protocol.name
                )),
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "a protocol crate and the registry disagree: {}",
        wrong.join("; ")
    );
}

#[test]
fn a_conditional_protocol_crate_global_is_never_advertised_above_its_declared_version() {
    let (session_socket, _) = registries();
    let mut wrong = Vec::new();
    for protocol in gnoblin_wayland_protocols::CONDITIONAL {
        for interface in protocol.interfaces {
            if let Some(version) = session_socket.get(interface.name)
                && *version > interface.version
            {
                wrong.push(format!(
                    "{} ({}): declares {}, advertises {version}",
                    interface.name, protocol.name, interface.version
                ));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "a protocol crate and the registry disagree: {}",
        wrong.join("; ")
    );
}
