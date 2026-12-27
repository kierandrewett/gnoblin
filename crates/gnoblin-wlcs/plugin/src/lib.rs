//! The plugin the wlcs session runs beside the bundled ones: what the conformance harness needs of a session that a person's
//! desktop never does.
//!
//! It serves `wlcs_harness_v1` (`../protocol/wlcs-harness.xml`) and nothing else, and only the `config.kdl` the harness writes
//! enables it:
//!
//! - `place` moves a window where a wlcs test asks. The harness sends it on the test client's own connection, so the surface it
//!   names is that client's; the window is moved through the tree as any plugin moves one.
//! - `settle` answers once the plugins have answered what the compositor sent them. The plugins share one link to the tree, and
//!   the compositor applies its writes in order, so a write of this plugin that is answered was applied after every write that was
//!   sent before it. One such round is not enough: an event the compositor sent in the frame that answers it reaches the plugin it
//!   is for only after the answer, and that plugin's write goes out after. [`ROUNDS`] rounds cover an answer to an answer.

use std::cell::RefCell;

use gnoblin::hooks::{Arg, ProtocolEvent, ProtocolSender};
use gnoblin::tree::Node;
use gnoblin::{CoreError, Gnoblin, Host};

/// The protocol, as the harness generates its side from it too.
const XML: &str = include_str!("../../protocol/wlcs-harness.xml");

/// `wlcs_harness_settled_v1.done`, its one event.
const DONE: u32 = 0;

/// How many write-and-answer rounds a settle waits for.
const ROUNDS: u32 = 4;

thread_local! {
    /// The node each settle round writes to, made on the first settle. It is never inserted, so it shows nothing.
    static MARKER: RefCell<Option<Node>> = const { RefCell::new(None) };
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let poster = g.host().poster();
    g.host()
        .serve_protocol(XML, "wlcs_harness_v1", 1, move |sender, message| {
            if message.kind != ProtocolEvent::Request {
                return;
            }
            match (message.request, message.args.as_slice()) {
                ("place", [Arg::Node { node, .. }, Arg::Int(x), Arg::Int(y)]) => {
                    let (node, x, y) = (*node, f64::from(*x), f64::from(*y));
                    let _ = poster.post(move |g| {
                        if let Err(error) = g.window(node).and_then(|window| window.set_position(x, y)) {
                            g.log(&format!("wlcs-harness: no window to place at {x},{y}: {error}"));
                        }
                    });
                }
                ("settle", [Arg::NewId { handle, .. }]) => {
                    let (sender, settled) = (*sender, *handle);
                    let _ = poster.post(move |g| settle(g, sender, settled, ROUNDS));
                }
                _ => {}
            }
        })?;
    g.log("wlcs-harness: serving wlcs_harness_v1");
    Ok(())
}

/// Writes to the marker and waits for the answer, `rounds` times, then sends `done` on `settled`. A round that cannot write
/// answers at once: the harness then goes on rather than waits for ever.
fn settle(g: &Host, sender: ProtocolSender, settled: u64, rounds: u32) {
    let next = g.clone();
    let written = marker(g)
        .and_then(|marker| marker.set("x", f64::from(rounds)))
        .and_then(|()| {
            g.flush(move |_| {
                if rounds > 1 {
                    settle(&next, sender, settled, rounds - 1);
                } else {
                    let _ = sender.send(settled, DONE, &[]);
                }
            })
        });
    if let Err(error) = written {
        g.log(&format!("wlcs-harness: a settle round could not write: {error}"));
        let _ = sender.send(settled, DONE, &[]);
    }
}

/// The marker node, made the first time.
fn marker(g: &Host) -> gnoblin::Result<Node, CoreError> {
    MARKER.with(|marker| {
        if let Some(node) = marker.borrow().as_ref() {
            return Ok(node.clone());
        }
        let node = g.create_node("node")?;
        node.set("visible", false)?;
        node.set("input", false)?;
        *marker.borrow_mut() = Some(node.clone());
        Ok(node)
    })
}
