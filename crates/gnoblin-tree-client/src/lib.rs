//! The client side of the tree protocol.
//!
//! [`tree_mirror`] holds the plugin's copy of the object graph and the transaction builder
//! that turns a plugin's edits into a batch the compositor applies. [`tree_link`] carries those
//! batches over the owner socket.
//!
//! [`gate`] is the transaction gate (one in flight, refusals sent again) and [`session`] the whole connection built on the mirror,
//! the builder and the gate: the one place the plugin side of the tree protocol is implemented.

pub mod gate;
pub mod session;
pub mod slot_link;
pub mod tree_link;
pub mod tree_mirror;
