//! Example 47: a Wayland protocol a plugin serves.
//!
//! A plugin hands the compositor a protocol's XML and names its global; the compositor advertises the global while the plugin runs
//! and calls the plugin, on the compositor thread, for each bind, request and destroyed object. This plugin serves
//! `example_counter_v1` (`protocol.xml` beside this crate): a client asks the global `example_counter_manager_v1` for a counter that
//! starts at a number, adds to it, and is sent the total after each add. An add that would leave the range of an int is the
//! protocol error `overflow`, which disconnects the client.
//!
//! The totals live in a table keyed by the counter's handle, under a lock only the compositor thread takes. Switching the plugin off
//! removes the global. Every line it logs starts with `protocol:`. Build it with `cargo build -p gnoblin-example-native-protocol` and
//! enable it with `native-protocol { watch true }`; the client beside it (`cargo run -p gnoblin-example-native-protocol-client -- 10 2 3`)
//! makes a counter at 10, adds 2 and 3 and prints each total.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use gnoblin::Gnoblin;
use gnoblin::hooks::{Arg, EventArg, ProtocolEvent};

/// The protocol, as the client generates its code from it too.
const XML: &str = include_str!("../protocol.xml");

/// `example_counter_v1.total`, the interface's first event.
const TOTAL: u32 = 0;
/// `example_counter_v1.error.overflow`.
const OVERFLOW: u32 = 0;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    let poster = g.host().poster();
    let totals: Arc<Mutex<HashMap<u64, i32>>> = Arc::default();
    g.host()
        .serve_protocol(XML, "example_counter_manager_v1", 1, move |sender, message| {
            let mut totals = totals.lock().unwrap_or_else(PoisonError::into_inner);
            match (message.kind, message.request, message.args.as_slice()) {
                (ProtocolEvent::Request, "get_counter", [Arg::NewId { handle, .. }, Arg::Int(start)]) => {
                    totals.insert(*handle, *start);
                    let _ = sender.send(*handle, TOTAL, &[EventArg::Int(*start)]);
                    let (client, start) = (message.client, *start);
                    let _ =
                        poster.post(move |g| g.log(&format!("protocol: client {client} made a counter at {start}")));
                }
                (ProtocolEvent::Request, "add", [Arg::Int(amount)]) => {
                    let Some(total) = totals.get_mut(&message.object) else {
                        return;
                    };
                    match total.checked_add(*amount) {
                        Some(sum) => {
                            *total = sum;
                            let _ = sender.send(message.object, TOTAL, &[EventArg::Int(sum)]);
                        }
                        None => {
                            let _ = sender.post_error(
                                message.object,
                                OVERFLOW,
                                "the total would leave the range of an int",
                            );
                        }
                    }
                }
                (ProtocolEvent::Destroyed, ..) => {
                    totals.remove(&message.object);
                }
                _ => {}
            }
        })?;
    g.log("protocol: serving example_counter_manager_v1");
    Ok(())
}
