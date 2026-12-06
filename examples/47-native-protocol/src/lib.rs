//! Example 47: a Wayland protocol a plugin serves.
//!
//! A plugin hands the compositor a protocol's XML and names its global; the compositor advertises the global while the plugin runs
//! and calls the plugin, on the compositor thread, for each bind, request and destroyed object. This plugin serves
//! `example_counter_v1` (`protocol.xml` beside this crate): a client asks the global `example_counter_manager_v1` for a counter that
//! starts at a number, adds to it, and is sent the total after each add. An add that would leave the range of an int is the
//! protocol error `overflow`, which disconnects the client.
//!
//! It shows the three things a protocol of a plugin can do beyond requests and events of its own:
//!
//! - An event makes an object: `split` halves a counter, and the plugin makes the new counter with
//!   [`ProtocolSender::create`](gnoblin::hooks::ProtocolSender::create) and sends it as the `new_id` of the event `split`.
//! - The compositor's own objects cross as tree nodes: `identify` names a `wl_surface`, an `xdg_toplevel`, a `wl_output` and a
//!   `wl_seat`, which the plugin is given as nodes (the window, the screen, the seat) and names back in `identified`, where the
//!   compositor turns each node into the client's own object again.
//! - The protocol ends with the plugin: switching it off removes the global, sends each counter the destructor event `discarded`,
//!   and disconnects a client that still holds the manager, which has no destructor event, with a protocol error.
//!
//! The totals live in a table keyed by the counter's handle, under a lock only the compositor thread takes. Every line it logs starts
//! with `protocol:`. Build it with `cargo build -p gnoblin-example-native-protocol` and enable it with `native-protocol { watch true
//! }`; the client beside it (`cargo run -p gnoblin-example-native-protocol-client -- 10 2 3`) makes a counter at 10, adds 2 and 3
//! and prints each total.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use gnoblin::Gnoblin;
use gnoblin::hooks::{Arg, EventArg, ProtocolEvent};

/// The protocol, as the client generates its code from it too.
const XML: &str = include_str!("../protocol.xml");

/// `example_counter_manager_v1.identified`, the manager's first event.
const IDENTIFIED: u32 = 0;
/// `example_counter_v1.total`, the counter's first event.
const TOTAL: u32 = 0;
/// `example_counter_v1.split`, the counter's second event.
const SPLIT: u32 = 1;
/// `example_counter_v1.error.overflow`.
const OVERFLOW: u32 = 0;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    let poster = g.host().poster();
    let totals: Arc<Mutex<HashMap<u64, i32>>> = Arc::default();
    g.host()
        .serve_protocol(XML, "example_counter_manager_v1", 1, move |sender, message| {
            let mut totals = totals.lock().unwrap_or_else(PoisonError::into_inner);
            let client = message.client;
            match (message.kind, message.request, message.args.as_slice()) {
                (ProtocolEvent::Request, "get_counter", [Arg::NewId { handle, .. }, Arg::Int(start)]) => {
                    totals.insert(*handle, *start);
                    let _ = sender.send(*handle, TOTAL, &[EventArg::Int(*start)]);
                    let start = *start;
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
                (ProtocolEvent::Request, "split", []) => {
                    let Some(&total) = totals.get(&message.object) else {
                        return;
                    };
                    // The new counter is the client's once the event `split` names it; its total follows that event.
                    let Ok(half) = sender.create(message.object, "example_counter_v1") else {
                        return;
                    };
                    let (given, kept) = (total.div_euclid(2), total - total.div_euclid(2));
                    if sender.send(message.object, SPLIT, &[EventArg::NewId(half)]).is_ok() {
                        totals.insert(half, given);
                        totals.insert(message.object, kept);
                        let _ = sender.send(half, TOTAL, &[EventArg::Int(given)]);
                        let _ = sender.send(message.object, TOTAL, &[EventArg::Int(kept)]);
                    }
                }
                (
                    ProtocolEvent::Request,
                    "identify",
                    [
                        Arg::Node { node: surface, .. },
                        Arg::Node { node: toplevel, .. },
                        Arg::Node { node: output, .. },
                        Arg::Node { node: seat, .. },
                    ],
                ) => {
                    let nodes = format!(
                        "surface={} toplevel={} output={} seat={}",
                        surface.0, toplevel.0, output.0, seat.0
                    );
                    let _ = sender.send(
                        message.object,
                        IDENTIFIED,
                        &[
                            EventArg::Node(*surface),
                            EventArg::Node(*toplevel),
                            EventArg::Node(*output),
                            EventArg::Node(*seat),
                            EventArg::Str(Some(&nodes)),
                        ],
                    );
                    let _ = poster.post(move |g| g.log(&format!("protocol: client {client} identified {nodes}")));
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
