//! The object model on the wire.
//!
//! The schema declares objects, properties, methods, signals and error codes; the
//! envelope (`proto/envelope.proto`) carries a namespace, a member and a payload.
//! Between those two sits the part of the IPC that is not an object member:
//! subscribing, the observation stream and the request layer. It is hand-written
//! here for the same reason the envelope is: an envelope is the layer that carries
//! schema members, so the members that *are* the layer cannot be schema members
//! themselves.
//!
//! Payload layout is fixed and big-endian, with `u64` lengths so a payload can
//! never carry a length a `u32` would have to truncate:
//!
//! | member                        | direction | payload                                          |
//! | ----------------------------- | --------- | ------------------------------------------------ |
//! | `object.subscribe`            | client    | filter                                            |
//! | reply to `object.subscribe`   | compositor| snapshot                                          |
//! | `object.call`                 | client    | object, method, arguments                         |
//! | reply to `object.call`        | compositor| operation                                         |
//! | `request.claim`               | client    | request                                           |
//! | `request.answer`              | client    | request, answer                                   |
//! | `request.decline`             | client    | request                                           |
//! | `object.opened`               | compositor| revision, object view                             |
//! | `object.changed`              | compositor| revision, object, property, value                 |
//! | `object.signalled`            | compositor| revision, object, signal, fields                  |
//! | `object.closed`               | compositor| revision, object                                  |
//! | `operation.finished`          | compositor| revision, operation, object, outcome              |
//! | `request.offer`               | privileged| slot, title, message, timeout                      |
//! | `request.offered`             | compositor| request, deadline, slot, title, message            |
//! | `request.answered`            | compositor| request, answer (flagged sensitive)                |
//! | `request.finished`            | compositor| request, completion                               |
//! | `slot.claim`                  | client    | slot, provider                                    |
//! | `slot.release`                | client    | slot                                              |
//! | `config.commit`               | privileged| document bytes                                    |
//! | `config.current`              | privileged| nothing; the last accepted revision and document  |
//! | `plugin.reload`, `plugin.status`| privileged| nothing; the in-process plugin's status             |
//!
//! Every observation payload starts with its revision, so the client can enforce
//! the same ordering rule the graph does and never has to infer it.
//!
//! A member this build does not know decodes to `None` rather than an error:
//! additions are compatible by construction (the caret version rule), so a newer
//! compositor may send members this client does not use, and dropping them is what
//! keeps an older client working.

use gnoblin_model::{
    DeclineReason, ErrorCode, Fields, Filter, ObjectId, ObjectView, Observation, OperationId, OperationOutcome,
    Provider, RequestCompletion, RequestId, Revision, Snapshot, Tick, TypeKey, Value,
};
use gnoblin_proto::Envelope;
use zeroize::Zeroizing;

use crate::error::WireError;

/// The namespace of every member on this layer.
pub const NAMESPACE: &str = "gnoblin";

/// The members this layer defines.
pub mod member {
    /// Client to compositor: subscribe and receive a snapshot.
    pub const SUBSCRIBE: &str = "object.subscribe";
    /// Client to compositor: call a declared method.
    pub const CALL: &str = "object.call";
    /// Client to compositor: claim an offered request.
    pub const CLAIM: &str = "request.claim";
    /// Client to compositor: answer a request it holds. The schema marks its
    /// `answer` field secret, so every frame for it is flagged sensitive.
    pub const ANSWER: &str = "request.answer";
    /// Client to compositor: decline a request it holds. The schema marks no field
    /// secret, because a declined request carries no value.
    pub const DECLINE: &str = "request.decline";
    /// Compositor to client: an object came into existence.
    pub const OPENED: &str = "object.opened";
    /// Compositor to client: one property changed.
    pub const CHANGED: &str = "object.changed";
    /// Compositor to client: a declared signal was raised.
    pub const SIGNALLED: &str = "object.signalled";
    /// Compositor to client: an object ended.
    pub const CLOSED: &str = "object.closed";
    /// Compositor to client: a method call finished.
    pub const OPERATION_FINISHED: &str = "operation.finished";
    /// Compositor to client: a request is available to claim.
    pub const REQUEST_OFFERED: &str = "request.offered";
    /// Compositor to client: a request ended.
    pub const REQUEST_FINISHED: &str = "request.finished";
    /// Privileged client to compositor: offer a request to the slot that owns it.
    pub const OFFER: &str = "request.offer";
    /// Client to compositor: claim a slot, so offers for it come to this
    /// connection.
    pub const SLOT_CLAIM: &str = "slot.claim";
    /// Client to compositor: release a slot this connection claimed.
    pub const SLOT_RELEASE: &str = "slot.release";
    /// Privileged client to compositor: commit a configuration document.
    pub const CONFIG_COMMIT: &str = "config.commit";
    /// Privileged client to compositor: the last document the compositor accepted.
    pub const CONFIG_CURRENT: &str = "config.current";
    /// Privileged client to compositor: re-read the configuration. The compositor
    /// asks the runtime to do it and answers with the revision the runtime commits.
    pub const CONFIG_RELOAD: &str = "config.reload";
    /// Privileged runtime to compositor: the reload it was asked for was refused. The
    /// message says where the document is wrong.
    pub const CONFIG_REJECT: &str = "config.reject";
    /// Privileged client to compositor: every plugin of the session in load order, with its state, where its file came from, its
    /// running generation and its last error (`gnoblinctl plugin list`). Read-only: `config.kdl` is the only control.
    pub const PLUGIN_LIST: &str = "plugin.list";
    /// Privileged client to compositor: call a function a plugin exports, by its name in the session's one table of exports, with
    /// arguments as text (`gnoblinctl plugin call`). The reply is the export's answer; a refusal says no plugin holds the name, or
    /// how the export failed.
    pub const PLUGIN_CALL: &str = "plugin.call";
    /// Privileged client to compositor: ask the built-in portal UI to decide a
    /// request. The answer comes later, as the reply to this request.
    pub const PORTAL_UI: &str = "portal.ui";
    /// Privileged client to compositor: withdraw the portal request this connection
    /// holds. Its late answer is dropped.
    pub const PORTAL_CANCEL: &str = "portal.cancel";
    /// Input client to compositor: route one key to the open portal dialog.
    pub const PORTAL_KEY: &str = "portal.key";
    /// Screenshot client to compositor: take one still picture of an output. The reply
    /// payload is the PNG. Privileged.
    pub const CAPTURE_SCREEN: &str = "capture.screen";
    /// Portal client to compositor: the user approved a remote desktop session for these
    /// devices, so the compositor lets that session's EIS connection inject them.
    /// Privileged.
    pub const REMOTE_GRANT: &str = "remote.grant";
    /// Portal client to compositor: the user refused a remote desktop session. Privileged.
    pub const REMOTE_REFUSE: &str = "remote.refuse";
    /// Portal client to compositor: open the one-shot EIS socket of an approved remote
    /// desktop session. The reply payload is its path. Privileged.
    pub const REMOTE_CONNECT: &str = "remote.connect";
    /// Portal client to compositor: a remote desktop session ended, so its EIS connection
    /// ends. Privileged.
    pub const REMOTE_END: &str = "remote.end";
    /// Portal client to compositor: the user approved a screen cast of one source, an output or a View.
    /// Privileged.
    pub const CAST_GRANT: &str = "cast.grant";
    /// Portal client to compositor: start the PipeWire stream of an approved screen cast.
    /// The reply payload names the node. Privileged.
    pub const CAST_START: &str = "cast.start";
    /// Portal client to compositor: a screen cast session ended, so its stream ends.
    /// Privileged.
    pub const CAST_END: &str = "cast.end";
    /// Privileged client to compositor: connect a new virtual output of a width and height in pixels at a scale. The reply
    /// names its output number and connector; the output object appears in the graph on the session's next turn. Only a
    /// backend of virtual outputs (headless) has them to add.
    pub const OUTPUT_ADD: &str = "output.add";
    /// Privileged client to compositor: disconnect a virtual output by its number.
    pub const OUTPUT_REMOVE: &str = "output.remove";
    /// Privileged client to compositor: every output the session publishes, with its number (the one `cast.grant` and the
    /// EIS region mapping ids name), its connector and the identity of its `output` object.
    pub const OUTPUT_LIST: &str = "output.list";
}

/// The error codes this layer reports in an error frame.
pub mod code {
    /// Another owner holds the request.
    pub const REQUEST_TAKEN: &str = "request-taken";
    /// The request already finished.
    pub const REQUEST_FINISHED: &str = "request-finished";
    /// The compositor never offered the request, or it is forgotten.
    pub const REQUEST_UNKNOWN: &str = "request-unknown";
    /// No live object has that identity.
    pub const OBJECT_UNKNOWN: &str = "object-unknown";
    /// The window's process is no longer the one that connected: it exited, or its pid
    /// names another process, so nothing is signalled.
    pub const PROCESS_CHANGED: &str = "process-changed";
    /// The member is not one this layer serves.
    pub const UNKNOWN_MEMBER: &str = gnoblin_proto::UNKNOWN_MEMBER;
    /// This connection does not hold the capability the member needs.
    ///
    /// A member a privileged connection serves is answered with this rather than
    /// `unknown-member` when an ordinary connection calls it: the member exists, and
    /// the caller is what is missing.
    pub const DENIED: &str = "denied";
    /// The slot name is not one this build has.
    pub const UNKNOWN_SLOT: &str = "unknown-slot";
    /// A reload was refused by the session owner, which kept the last accepted document.
    pub const CONFIG_REJECTED: &str = "config-rejected";
    /// No session owner is connected, so nothing can reload the configuration.
    pub const NO_RUNTIME: &str = "no-runtime";
    /// The session runs no plugin host in the compositor's process, so there is no plugin to list or call.
    pub const NO_PLUGIN_HOST: &str = "no-plugin-host";
    /// No plugin holds the export a `plugin.call` named, or the export failed; the message says which, naming the plugin.
    pub const PLUGIN_CALL_FAILED: &str = "plugin-call-failed";
    /// The runtime did not answer the reload within its deadline.
    pub const RELOAD_TIMEOUT: &str = "reload-timeout";
    /// No provider claims the slot, so the request was not offered.
    ///
    /// Fail closed: a request nobody will answer ends here instead of waiting out its
    /// deadline on the host that needed the decision.
    pub const NO_PROVIDER: &str = "no-provider";
    /// The session is locked, or the lock embargoes capture: no pixel is read.
    pub const CAPTURE_LOCKED: &str = "locked";
    /// There is no output to take a picture of.
    pub const CAPTURE_NO_OUTPUT: &str = "no-output";
    /// The output has no frame to read back.
    pub const CAPTURE_UNAVAILABLE: &str = "unavailable";
    /// The picture is larger than one frame can carry.
    pub const CAPTURE_TOO_LARGE: &str = "too-large";
    /// The frame could not be encoded as PNG.
    pub const CAPTURE_ENCODE_FAILED: &str = "encode-failed";
    /// The session has no recorded user consent, so nothing is started or connected for it.
    pub const NO_CONSENT: &str = "no-consent";
    /// The user refused this session. A refused session stays refused until it ends.
    pub const CONSENT_REFUSED: &str = "consent-refused";
    /// The session name is held by another connection, or already decided.
    pub const SESSION_TAKEN: &str = "session-taken";
    /// The session name is not one this connection consented.
    pub const SESSION_UNKNOWN: &str = "session-unknown";
    /// A consent that approves no device.
    pub const NO_DEVICES: &str = "no-devices";
    /// The View a screen cast names is not in the scene, or has no size to cast.
    pub const CAPTURE_NO_VIEW: &str = "no-view";
    /// The window a screen cast or its consent question names is not a window the compositor shows.
    pub const CAPTURE_NO_WINDOW: &str = "no-window";
    /// The session's backend drives displays or host windows, so it has no virtual output to add or remove.
    pub const NO_VIRTUAL_OUTPUTS: &str = "no-virtual-outputs";
    /// No output of the session has that number.
    pub const OUTPUT_UNKNOWN: &str = "output-unknown";
}

/// The output `cast.grant` names when the user chose none: the first output the compositor has
/// when the stream starts. The portal does not know the compositor's output identities, so it
/// says "the first one" instead of guessing a number.
pub const OUTPUT_FIRST: u64 = u64::MAX;

/// The option of a `portal.ui` screen cast request that names the window the user is asked to share: a `uint`
/// holding the window's compositor identity. The compositor resolves it, words the question with the window's own
/// title and app id, and refuses a `cast.grant` of a window the user was not asked about.
pub const PORTAL_OPTION_WINDOW: &str = "window";

/// What the user approved a screen cast of, as `cast.grant` names it.
///
/// An output is named by its number, or by [`OUTPUT_FIRST`] for the first one the compositor has. A View is named
/// by its node id, which the plugin or an extension that made the View knows and a sandboxed app does not: the
/// portal can only name a View the caller named itself. A window is named by its compositor identity (the `id` of
/// its `window` object), and the user was asked about that one window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastSource {
    /// An output, by its number or [`OUTPUT_FIRST`].
    Output(u64),
    /// A View node, by its node id: the stream carries what the View draws, at the size it is drawn.
    View(u64),
    /// One window, by its compositor identity: the stream carries the window's pixels at the window's size and
    /// follows it when it is moved or resized.
    Window(u64),
}

/// One decoded frame from the compositor.
#[derive(Clone, PartialEq)]
pub enum Incoming {
    /// A change to the object graph.
    Observation(Observation),
    /// A request this client may claim, with what the host that offered it says the
    /// provider has to show.
    Offered {
        /// The request.
        request: RequestId,
        /// When it fails if nobody claims and answers it.
        deadline: Tick,
        /// The slot the request was offered to.
        slot: String,
        /// The title the provider shows.
        title: String,
        /// The sentence the provider shows.
        message: String,
        /// What the request is about, for a provider that answers by subject. Empty when
        /// the offer named none.
        subject: Vec<u8>,
    },
    /// The answer to a request this connection offered. Only the host that offered
    /// the request ever receives this, and the frame is flagged sensitive because it
    /// carries what the user typed.
    Answered {
        /// The request.
        request: RequestId,
        /// The provider's answer, in the slot's own encoding.
        answer: Zeroizing<Vec<u8>>,
    },
    /// A request ended. The outcome carries no answer value: only the host that
    /// offered the request reads that.
    Finished {
        /// The request that ended.
        request: RequestId,
        /// How it ended.
        completion: RequestCompletion,
    },
}

// The answer is a secret, so a log or a panic shows its length, never its bytes.
impl std::fmt::Debug for Incoming {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Incoming::Observation(observation) => f.debug_tuple("Observation").field(observation).finish(),
            Incoming::Offered {
                request,
                deadline,
                slot,
                title,
                message,
                subject,
            } => f
                .debug_struct("Offered")
                .field("request", request)
                .field("deadline", deadline)
                .field("slot", slot)
                .field("title", title)
                .field("message", message)
                .field("subject", subject)
                .finish(),
            Incoming::Answered { request, answer } => f
                .debug_struct("Answered")
                .field("request", request)
                .field("answer", &format_args!("{} bytes redacted", answer.len()))
                .finish(),
            Incoming::Finished { request, completion } => f
                .debug_struct("Finished")
                .field("request", request)
                .field("completion", completion)
                .finish(),
        }
    }
}

/// A request asking for a subscription's snapshot first.
pub fn subscribe(request_id: u64, filter: Filter) -> Envelope {
    let mut writer = Writer::new();
    match filter {
        Filter::All => writer.u8(0),
        Filter::Object(object) => {
            writer.u8(1);
            writer.u64(object.get());
        }
    }
    Envelope::request(NAMESPACE, member::SUBSCRIBE, request_id, writer.finish())
}

/// A request calling a declared method.
pub fn call(request_id: u64, object: ObjectId, method: &str, arguments: &Fields) -> Envelope {
    let mut writer = Writer::new();
    writer.u64(object.get());
    writer.text(method);
    writer.fields(arguments);
    Envelope::request(NAMESPACE, member::CALL, request_id, writer.finish())
}

/// A request claiming an offered request.
pub fn claim(request_id: u64, request: RequestId) -> Envelope {
    let mut writer = Writer::new();
    writer.u64(request.get());
    Envelope::request(NAMESPACE, member::CLAIM, request_id, writer.finish())
}

/// A request answering a request the client holds.
///
/// An empty `answer` is a real answer — consent with no content — and is encoded as
/// a zero-length value, not as an ended request: ending has its own member, so the
/// two outcomes can never be confused by their bytes.
pub fn answer(request_id: u64, request: RequestId, answer: &[u8]) -> Envelope {
    let mut writer = Writer::new();
    writer.u64(request.get());
    writer.bytes(answer);
    Envelope::request(NAMESPACE, member::ANSWER, request_id, writer.finish())
}

/// A request declining a request the client holds: the provider will not answer it.
///
/// This is the refusal and provider-gone outcome, and it carries no value at all,
/// which is why its frame is never flagged sensitive. A reason, when given, trails
/// the request id; a decline without one is the frame sent before reasons existed.
pub fn decline(request_id: u64, request: RequestId, reason: Option<DeclineReason>) -> Envelope {
    let mut writer = Writer::new();
    writer.u64(request.get());
    if let Some(reason) = reason {
        writer.u8(reason_tag(reason));
    }
    Envelope::request(NAMESPACE, member::DECLINE, request_id, writer.finish())
}

/// An offer, sent as a request frame so it carries a correlation id and looks to
/// the client like the request it is. The client does not answer it: it claims
/// through [`claim`] and answers through [`answer`].
///
/// The proposition travels with the offer because the schema's `request` object
/// carries only the identity and the deadline, and a provider that had to ask what a
/// request is about would need a second round trip before it could draw anything.
pub fn offer(
    request_id: u64,
    request: RequestId,
    deadline: Tick,
    slot: &str,
    title: &str,
    message: &str,
    subject: &[u8],
) -> Envelope {
    let mut writer = Writer::new();
    writer.u64(request.get());
    writer.u64(deadline.get());
    writer.text(slot);
    writer.text(title);
    writer.text(message);
    writer.bytes(subject);
    Envelope::request(NAMESPACE, member::REQUEST_OFFERED, request_id, writer.finish())
}

/// The answer to a request, sent to the connection that offered it.
///
/// It travels as an *event* on the schema's `request.answer` member, so the generated
/// sensitivity table flags it and [`Envelope::redact`] drops the bytes: an answer is
/// the one frame on this layer that carries a password, and no host has to remember
/// that to log it safely.
pub fn answered(request: RequestId, answer: &[u8]) -> Envelope {
    let mut writer = Writer::new();
    writer.u64(request.get());
    writer.bytes(answer);
    Envelope::event(NAMESPACE, member::ANSWER, writer.finish())
}

/// A request offering a request to the slot that owns it. Privileged.
pub fn request_offer(
    request_id: u64,
    slot: &str,
    title: &str,
    message: &str,
    subject: &[u8],
    timeout_ms: u64,
) -> Envelope {
    let mut writer = Writer::new();
    writer.text(slot);
    writer.text(title);
    writer.text(message);
    writer.bytes(subject);
    writer.u64(timeout_ms);
    Envelope::request(NAMESPACE, member::OFFER, request_id, writer.finish())
}

/// A request claiming a slot.
pub fn slot_claim(request_id: u64, slot: &str, provider: Provider) -> Envelope {
    let mut writer = Writer::new();
    writer.text(slot);
    writer.text(provider.as_str());
    Envelope::request(NAMESPACE, member::SLOT_CLAIM, request_id, writer.finish())
}

/// A request releasing a slot this connection claimed.
pub fn slot_release(request_id: u64, slot: &str) -> Envelope {
    let mut writer = Writer::new();
    writer.text(slot);
    Envelope::request(NAMESPACE, member::SLOT_RELEASE, request_id, writer.finish())
}

/// A request committing a configuration document. Privileged.
pub fn config_commit(request_id: u64, document: &[u8]) -> Envelope {
    let mut writer = Writer::new();
    writer.bytes(document);
    Envelope::request(NAMESPACE, member::CONFIG_COMMIT, request_id, writer.finish())
}

/// A request asking the runtime to re-read the configuration. Privileged, and empty:
/// the runtime owns the document, so the request names nothing to load.
pub fn config_reload(request_id: u64) -> Envelope {
    Envelope::request(NAMESPACE, member::CONFIG_RELOAD, request_id, Vec::new())
}

/// A request for the plugins of the session. Privileged, and empty.
pub fn plugin_list(request_id: u64) -> Envelope {
    Envelope::request(NAMESPACE, member::PLUGIN_LIST, request_id, Vec::new())
}

/// One plugin as `plugin.list` reports it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginRow {
    /// Its name: the name of its block in `config.kdl`, or of its file for one named on the command line.
    pub name: String,
    /// `running`, `starting`, `degraded`, `crashed`, `failed`, `stopped`, `missing` or `disabled`.
    pub state: String,
    /// Where its file was found: `bundled`, `user`, `installed` or `path`; empty when it was not looked for.
    pub source: String,
    /// Its file; empty when it was not found.
    pub path: String,
    /// The running generation, 0 when none runs.
    pub generation: u64,
    /// Why it failed or is missing, or why its last reload did not take over; empty when nothing went wrong.
    pub error: String,
    /// The plugin host's account of its generation chain, one fact per line: the running generation, the reloads committed and
    /// failed, the retired libraries kept mapped, a waiting reload, the last reload's outcome and the last failed build. Empty
    /// when the plugin was never loaded.
    pub status: String,
    /// What its file is: `native` (a library the plugin host loads), or a program plugin's `python`, `node` or `executable`; empty when
    /// it was not found.
    pub kind: String,
}

/// Encode the answer to `plugin.list`.
pub fn plugin_list_payload(rows: &[PluginRow]) -> Vec<u8> {
    let mut writer = Writer::new();
    writer.u64(rows.len() as u64);
    for row in rows {
        writer.text(&row.name);
        writer.text(&row.state);
        writer.text(&row.source);
        writer.text(&row.path);
        writer.u64(row.generation);
        writer.text(&row.error);
        writer.text(&row.status);
        writer.text(&row.kind);
    }
    writer.finish()
}

/// Decode the answer to `plugin.list`.
pub fn read_plugin_list(payload: &[u8]) -> Result<Vec<PluginRow>, WireError> {
    let mut reader = FrameReader::new(payload);
    let count = reader.u64()?;
    let mut rows = Vec::new();
    for _ in 0..count {
        rows.push(PluginRow {
            name: reader.text()?,
            state: reader.text()?,
            source: reader.text()?,
            path: reader.text()?,
            generation: reader.u64()?,
            error: reader.text()?,
            status: reader.text()?,
            kind: reader.text()?,
        });
    }
    reader.done()?;
    Ok(rows)
}

/// A call of the export `name` with `args`, each as text (`gnoblinctl plugin call NAME ARGS`). Privileged. The plugin host reads each
/// argument as `config.kdl` reads a bare value; the reply carries the export's answer in words.
pub fn plugin_call(request_id: u64, name: &str, args: &[String]) -> Envelope {
    let mut writer = Writer::new();
    writer.text(name);
    writer.u64(args.len() as u64);
    for arg in args {
        writer.text(arg);
    }
    Envelope::request(NAMESPACE, member::PLUGIN_CALL, request_id, writer.finish())
}

/// Decode a `plugin.call` request: the export's name and its arguments.
pub fn read_plugin_call(payload: &[u8]) -> Result<(String, Vec<String>), WireError> {
    let mut reader = FrameReader::new(payload);
    let name = reader.text()?;
    let count = reader.u64()?;
    let mut args = Vec::new();
    for _ in 0..count {
        args.push(reader.text()?);
    }
    reader.done()?;
    Ok((name, args))
}

/// Encode the answer to `plugin.call`: what the export answered, in words.
pub fn plugin_call_payload(answer: &str) -> Vec<u8> {
    let mut writer = Writer::new();
    writer.text(answer);
    writer.finish()
}

/// Decode the answer to `plugin.call`.
pub fn read_plugin_call_answer(payload: &[u8]) -> Result<String, WireError> {
    let mut reader = FrameReader::new(payload);
    let answer = reader.text()?;
    reader.done()?;
    Ok(answer)
}

/// A request telling the compositor the runtime refused the reload, with the reason.
/// Privileged.
pub fn config_reject(request_id: u64, message: &str) -> Envelope {
    let mut writer = Writer::new();
    writer.text(message);
    Envelope::request(NAMESPACE, member::CONFIG_REJECT, request_id, writer.finish())
}

/// A request for a decision from the built-in portal UI. Privileged.
pub fn portal_ui(request_id: u64, request: &PortalRequest) -> Envelope {
    let mut writer = Writer::new();
    writer.text(&request.interface);
    writer.text(request.caller.app_id());
    writer.text(&request.prompt);
    writer.u64(request.timeout_ms);
    writer.fields(&request.options);
    writer.text(&request.parent_window);
    writer.u32(request.caller.pid());
    Envelope::request(NAMESPACE, member::PORTAL_UI, request_id, writer.finish())
}

/// A request to withdraw the portal request this connection holds. Privileged.
pub fn portal_cancel(request_id: u64) -> Envelope {
    Envelope::request(NAMESPACE, member::PORTAL_CANCEL, request_id, Vec::new())
}

/// The payload of a `capture.screen` request for the frame as the display shows it. An empty payload asks for the
/// frame the compositor composed.
pub const CAPTURE_DISPLAY: &[u8] = b"display";

/// A request for one still picture of an output, answered with the PNG. Privileged.
///
/// The picture is the frame the compositor composed: an output composed at a multiple of its mode (supersampling)
/// gives a picture of that many times the pixels.
pub fn capture_screen(request_id: u64) -> Envelope {
    Envelope::request(NAMESPACE, member::CAPTURE_SCREEN, request_id, Vec::new())
}

/// [`capture_screen`] for the frame as the display shows it: averaged down to the output's mode, which is the same
/// picture when the output is not supersampled.
pub fn capture_screen_display(request_id: u64) -> Envelope {
    Envelope::request(NAMESPACE, member::CAPTURE_SCREEN, request_id, CAPTURE_DISPLAY.to_vec())
}

/// The user approved a remote desktop session for these devices. Privileged: the portal
/// role makes this call after its consent dialog was answered yes.
pub fn remote_grant(request_id: u64, session: &str, devices: u32) -> Envelope {
    let mut writer = Writer::new();
    writer.text(session);
    writer.u32(devices);
    Envelope::request(NAMESPACE, member::REMOTE_GRANT, request_id, writer.finish())
}

/// A request that names one session and nothing else, for any member that takes only that.
fn session_request(member: &str, request_id: u64, session: &str) -> Envelope {
    let mut writer = Writer::new();
    writer.text(session);
    Envelope::request(NAMESPACE, member, request_id, writer.finish())
}

/// The user refused a remote desktop session. Privileged.
pub fn remote_refuse(request_id: u64, session: &str) -> Envelope {
    session_request(member::REMOTE_REFUSE, request_id, session)
}

/// Ask for the one-shot EIS socket of an approved remote desktop session. Privileged.
pub fn remote_connect(request_id: u64, session: &str) -> Envelope {
    session_request(member::REMOTE_CONNECT, request_id, session)
}

/// A remote desktop session ended: its EIS connection ends with it. Privileged.
pub fn remote_end(request_id: u64, session: &str) -> Envelope {
    session_request(member::REMOTE_END, request_id, session)
}

/// The user approved a screen cast of one source. Privileged: the portal role makes this
/// call after its consent dialog was answered yes.
pub fn cast_grant(request_id: u64, session: &str, source: CastSource) -> Envelope {
    let mut writer = Writer::new();
    writer.text(session);
    match source {
        CastSource::Output(output) => {
            writer.u8(CAST_SOURCE_OUTPUT);
            writer.u64(output);
        }
        CastSource::View(view) => {
            writer.u8(CAST_SOURCE_VIEW);
            writer.u64(view);
        }
        CastSource::Window(window) => {
            writer.u8(CAST_SOURCE_WINDOW);
            writer.u64(window);
        }
    }
    Envelope::request(NAMESPACE, member::CAST_GRANT, request_id, writer.finish())
}

/// The tag of an output in a `cast.grant` payload.
const CAST_SOURCE_OUTPUT: u8 = 0;
/// The tag of a View in a `cast.grant` payload.
const CAST_SOURCE_VIEW: u8 = 1;
/// The tag of a window in a `cast.grant` payload.
const CAST_SOURCE_WINDOW: u8 = 2;

/// Start the PipeWire stream of an approved screen cast. Privileged.
pub fn cast_start(request_id: u64, session: &str) -> Envelope {
    session_request(member::CAST_START, request_id, session)
}

/// A screen cast session ended: its stream ends with it. Privileged.
pub fn cast_end(request_id: u64, session: &str) -> Envelope {
    session_request(member::CAST_END, request_id, session)
}

/// Connect a new virtual output of `width` by `height` pixels at `scale_percent` (100 is a scale of 1, 150 is 1.5).
/// Privileged.
pub fn output_add(request_id: u64, width: u32, height: u32, scale_percent: u32) -> Envelope {
    let mut writer = Writer::new();
    writer.u32(width);
    writer.u32(height);
    writer.u32(scale_percent);
    Envelope::request(NAMESPACE, member::OUTPUT_ADD, request_id, writer.finish())
}

/// Disconnect the virtual output `output`. Privileged.
pub fn output_remove(request_id: u64, output: u64) -> Envelope {
    let mut writer = Writer::new();
    writer.u64(output);
    Envelope::request(NAMESPACE, member::OUTPUT_REMOVE, request_id, writer.finish())
}

/// Ask for every output the session publishes. Privileged.
pub fn output_list(request_id: u64) -> Envelope {
    Envelope::request(NAMESPACE, member::OUTPUT_LIST, request_id, Vec::new())
}

/// Decode an `output.add` request: the width and height in pixels and the scale in percent.
pub fn read_output_add(payload: &[u8]) -> Result<(u32, u32, u32), WireError> {
    let mut reader = FrameReader::new(payload);
    let width = reader.u32()?;
    let height = reader.u32()?;
    let scale_percent = reader.u32()?;
    reader.done()?;
    Ok((width, height, scale_percent))
}

/// Decode an `output.remove` request: the output's number.
pub fn read_output_remove(payload: &[u8]) -> Result<u64, WireError> {
    let mut reader = FrameReader::new(payload);
    let output = reader.u64()?;
    reader.done()?;
    Ok(output)
}

/// One output of the session, as `output.list` answers it and `output.add` names a new one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputRow {
    /// The output's number: what `cast.grant` takes as [`CastSource::Output`], `output.remove` takes, and an EIS region's
    /// mapping id names (`gnoblin-output-<number>`).
    pub number: u64,
    /// The connector name, the `name` property of the output's object.
    pub connector: String,
    /// The identity of the output's `output` object, 0 for an output `output.add` just made, whose object is published on
    /// the session's next turn.
    pub object: u64,
}

/// Encode the answer to `output.add` (one row) the way the compositor does.
#[must_use]
pub fn output_added_payload(row: &OutputRow) -> Vec<u8> {
    let mut writer = Writer::new();
    write_output_row(&mut writer, row);
    writer.finish()
}

/// Decode the answer to `output.add`.
pub fn read_output_added(payload: &[u8]) -> Result<OutputRow, WireError> {
    let mut reader = FrameReader::new(payload);
    let row = read_output_row(&mut reader)?;
    reader.done()?;
    Ok(row)
}

/// Encode the answer to `output.list` the way the compositor does.
#[must_use]
pub fn output_list_payload(rows: &[OutputRow]) -> Vec<u8> {
    let mut writer = Writer::new();
    writer.u64(rows.len() as u64);
    for row in rows {
        write_output_row(&mut writer, row);
    }
    writer.finish()
}

/// Decode the answer to `output.list`.
pub fn read_output_list(payload: &[u8]) -> Result<Vec<OutputRow>, WireError> {
    let mut reader = FrameReader::new(payload);
    let count = reader.u64()?;
    let mut rows = Vec::new();
    for _ in 0..count {
        rows.push(read_output_row(&mut reader)?);
    }
    reader.done()?;
    Ok(rows)
}

fn write_output_row(writer: &mut Writer, row: &OutputRow) {
    writer.u64(row.number);
    writer.text(&row.connector);
    writer.u64(row.object);
}

fn read_output_row(reader: &mut FrameReader<'_>) -> Result<OutputRow, WireError> {
    Ok(OutputRow {
        number: reader.u64()?,
        connector: reader.text()?,
        object: reader.u64()?,
    })
}

/// A request routing one key to the open portal dialog. The key is named `escape`,
/// `enter`, `tab`, `up`, `down`, `space`, `backspace`, or `text:` and one character.
pub fn portal_key(request_id: u64, key: &str, repeat: bool) -> Envelope {
    let mut writer = Writer::new();
    writer.text(key);
    writer.u8(u8::from(repeat));
    Envelope::request(NAMESPACE, member::PORTAL_KEY, request_id, writer.finish())
}

/// The answer to a `portal.ui` request, sent once the request settles.
pub fn portal_outcome(request_id: u64, kind: &str, detail: &str) -> Envelope {
    let mut writer = Writer::new();
    writer.text(kind);
    writer.text(detail);
    Envelope::reply(NAMESPACE, member::PORTAL_UI, request_id, writer.finish())
}

/// A request for the last document the compositor accepted. Privileged.
pub fn config_current(request_id: u64) -> Envelope {
    Envelope::request(NAMESPACE, member::CONFIG_CURRENT, request_id, Vec::new())
}

/// The end of a request, as a subscriber may learn it.
pub fn finished(request: RequestId, completion: RequestCompletion) -> Envelope {
    let mut writer = Writer::new();
    writer.u64(request.get());
    match completion {
        RequestCompletion::Answered => writer.u8(0),
        RequestCompletion::Ended => writer.u8(1),
        RequestCompletion::TimedOut => writer.u8(2),
        RequestCompletion::Refused(reason) => {
            writer.u8(3);
            writer.u8(reason_tag(reason));
        }
    }
    Envelope::event(NAMESPACE, member::REQUEST_FINISHED, writer.finish())
}

/// The wire tag for a decline reason. Tags are stable: a reason is added, never renumbered.
fn reason_tag(reason: DeclineReason) -> u8 {
    match reason {
        DeclineReason::Locked => 1,
        DeclineReason::Denied => 2,
        DeclineReason::Unavailable => 3,
    }
}

/// Read a decline reason tag.
fn read_reason(reader: &mut FrameReader) -> Result<DeclineReason, WireError> {
    match reader.u8()? {
        1 => Ok(DeclineReason::Locked),
        2 => Ok(DeclineReason::Denied),
        3 => Ok(DeclineReason::Unavailable),
        tag => Err(WireError::Tag(tag)),
    }
}

/// Encode one observation.
pub fn observation(observation: &Observation) -> Envelope {
    let mut writer = Writer::new();
    writer.u64(observation.revision().get());
    let member = match observation {
        Observation::Opened { view, .. } => {
            writer.view(view);
            member::OPENED
        }
        Observation::Changed {
            object,
            property,
            value,
            ..
        } => {
            writer.u64(object.get());
            writer.text(property);
            writer.value(value);
            member::CHANGED
        }
        Observation::Signalled {
            object, signal, fields, ..
        } => {
            writer.u64(object.get());
            writer.text(signal);
            writer.fields(fields);
            member::SIGNALLED
        }
        Observation::Closed { object, .. } => {
            writer.u64(object.get());
            member::CLOSED
        }
        Observation::Finished {
            operation,
            object,
            outcome,
            ..
        } => {
            writer.u64(operation.get());
            writer.u64(object.get());
            match outcome {
                OperationOutcome::Done => writer.u8(0),
                OperationOutcome::Failed(code) => {
                    writer.u8(1);
                    writer.text(code.as_str());
                }
                OperationOutcome::Value(value) => {
                    writer.u8(2);
                    writer.value(value);
                }
            }
            member::OPERATION_FINISHED
        }
    };
    Envelope::event(NAMESPACE, member, writer.finish())
}

/// Encode a snapshot, the payload of a `object.subscribe` reply.
pub fn snapshot_payload(snapshot: &Snapshot) -> Vec<u8> {
    let mut writer = Writer::new();
    writer.u64(snapshot.revision().get());
    writer.u64(snapshot.objects().len() as u64);
    for view in snapshot.objects() {
        writer.view(view);
    }
    writer.finish()
}

/// Decode a snapshot.
pub fn read_snapshot(payload: &[u8]) -> Result<Snapshot, WireError> {
    let mut reader = FrameReader::new(payload);
    let revision = Revision::new(reader.u64()?);
    let count = reader.length()?;
    let mut objects = Vec::new();
    for _ in 0..count {
        objects.push(reader.view()?);
    }
    reader.done()?;
    Ok(Snapshot::new(revision, objects))
}

/// Decode the operation id a `object.call` reply names.
pub fn read_operation(payload: &[u8]) -> Result<OperationId, WireError> {
    let mut reader = FrameReader::new(payload);
    let operation = OperationId::new(reader.u64()?);
    reader.done()?;
    Ok(operation)
}

/// Decode a `object.subscribe` request.
pub fn read_subscribe(payload: &[u8]) -> Result<Filter, WireError> {
    let mut reader = FrameReader::new(payload);
    let filter = match reader.u8()? {
        0 => Filter::All,
        1 => Filter::Object(ObjectId::new(reader.u64()?)),
        tag => return Err(WireError::Tag(tag)),
    };
    reader.done()?;
    Ok(filter)
}

/// Decode a `object.call` request.
pub fn read_call(payload: &[u8]) -> Result<(ObjectId, String, Fields), WireError> {
    let mut reader = FrameReader::new(payload);
    let object = ObjectId::new(reader.u64()?);
    let method = reader.text()?;
    let arguments = reader.fields()?;
    reader.done()?;
    Ok((object, method, arguments))
}

/// Decode a `request.claim` request.
pub fn read_claim(payload: &[u8]) -> Result<RequestId, WireError> {
    let mut reader = FrameReader::new(payload);
    let request = RequestId::new(reader.u64()?);
    reader.done()?;
    Ok(request)
}

/// Decode a `request.answer` request.
pub fn read_answer(payload: &[u8]) -> Result<(RequestId, Zeroizing<Vec<u8>>), WireError> {
    let mut reader = FrameReader::new(payload);
    let request = RequestId::new(reader.u64()?);
    let answer = Zeroizing::new(reader.bytes()?);
    reader.done()?;
    Ok((request, answer))
}

/// Decode a `request.decline` request. The reason trails the id and is absent from
/// a decline sent before reasons existed.
pub fn read_decline(payload: &[u8]) -> Result<(RequestId, Option<DeclineReason>), WireError> {
    let mut reader = FrameReader::new(payload);
    let request = RequestId::new(reader.u64()?);
    let reason = if reader.at_end() {
        None
    } else {
        Some(read_reason(&mut reader)?)
    };
    reader.done()?;
    Ok((request, reason))
}

/// Decode a `request.offer` request. Privileged.
pub fn read_offer(payload: &[u8]) -> Result<(String, String, String, Vec<u8>, u64), WireError> {
    let mut reader = FrameReader::new(payload);
    let slot = reader.text()?;
    let title = reader.text()?;
    let message = reader.text()?;
    let subject = reader.bytes()?;
    let timeout = reader.u64()?;
    reader.done()?;
    Ok((slot, title, message, subject, timeout))
}

/// The caller a portal request is made on behalf of, as the portal relay verified it on
/// the bus. The relay builds it from the D-Bus sender only: the pid from
/// `org.freedesktop.DBus.GetConnectionUnixProcessID` and the app id from the sandbox the
/// relay itself reads. No value inside a request payload supplies either one.
///
/// The compositor trusts the frame only because the peer that sends `portal.ui` is the
/// portal role, the one privileged peer the member is granted to. A peer without that
/// role never reaches the member, so the decoder does not re-verify the values.
///
/// Ownership checks read `pid` and nothing else from the request. `pid` `0` means the
/// relay could not learn the caller's pid; no process has that id, so no parent matches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedCaller {
    /// The caller's Unix process id as the bus reported it, or `0` when unknown.
    pid: u32,
    /// The caller's application id, empty when the caller is unsandboxed.
    app_id: String,
}

impl VerifiedCaller {
    /// A verified caller. The portal relay calls this with values from the bus; the
    /// compositor calls it only when decoding a `portal.ui` frame from the portal role.
    #[must_use]
    pub fn new(pid: u32, app_id: impl Into<String>) -> Self {
        Self {
            pid,
            app_id: app_id.into(),
        }
    }

    /// The caller's pid as the bus reported it, `0` when unknown.
    #[must_use]
    pub const fn pid(&self) -> u32 {
        self.pid
    }

    /// The caller's application id; empty when the caller is unsandboxed.
    #[must_use]
    pub fn app_id(&self) -> &str {
        &self.app_id
    }
}

/// A `portal.ui` request: the interface the caller asked for, the caller it asked on
/// behalf of, the prompt, how long the caller will wait, and the interface's own options
/// (a consent has none; a file or app chooser carries its fields here).
#[derive(Debug, Clone, PartialEq)]
pub struct PortalRequest {
    /// The portal interface name, such as `org.freedesktop.impl.portal.Access`.
    pub interface: String,
    /// Who the request is for, verified by the relay from the bus.
    pub caller: VerifiedCaller,
    /// The prompt shown to the user.
    pub prompt: String,
    /// How long the caller will wait for the answer, in milliseconds.
    pub timeout_ms: u64,
    /// The interface's own options, as named object-model values.
    pub options: Fields,
    /// The `parent_window` the caller named, exactly as it arrived: the empty string for
    /// none, or an `x11:` or `wayland:` identifier. The portal validates its form before it
    /// is sent; the compositor parses it again and resolves it. This is a claim, not a
    /// verified fact: the compositor resolves it and checks the owner against `caller`.
    pub parent_window: String,
}

/// Decode a `portal.ui` request.
pub fn read_portal_ui(payload: &[u8]) -> Result<PortalRequest, WireError> {
    let mut reader = FrameReader::new(payload);
    let interface = reader.text()?;
    let app_id = reader.text()?;
    let prompt = reader.text()?;
    let timeout_ms = reader.u64()?;
    let options = reader.fields()?;
    let parent_window = reader.text()?;
    let pid = reader.u32()?;
    reader.done()?;
    Ok(PortalRequest {
        interface,
        caller: VerifiedCaller::new(pid, app_id),
        prompt,
        timeout_ms,
        options,
        parent_window,
    })
}

/// Decode a `portal.key` request: the key's name and whether it is a repeat.
pub fn read_portal_key(payload: &[u8]) -> Result<(String, bool), WireError> {
    let mut reader = FrameReader::new(payload);
    let key = reader.text()?;
    let repeat = reader.u8()? != 0;
    reader.done()?;
    Ok((key, repeat))
}

/// Decode a `portal.ui` reply: how the request settled (`handled`, `cancelled` or
/// `error`) and the grant, reason or error code that says why.
pub fn read_portal_outcome(payload: &[u8]) -> Result<(String, String), WireError> {
    let mut reader = FrameReader::new(payload);
    let kind = reader.text()?;
    let detail = reader.text()?;
    reader.done()?;
    Ok((kind, detail))
}

/// What a consented screen cast stream is, as `cast.start` answers it: the PipeWire node
/// the stream is on, where what it shows sits in the layout, and how large that is there.
///
/// The layout is the logical coordinate space windows and outputs are placed in. The stream's own size is in pixels
/// and differs from the layout extent on an output with a scale above one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CastStream {
    /// The PipeWire node id the app reads.
    pub node: u32,
    /// The left edge of the captured output or window, in layout pixels. A View has no place in the layout, so it
    /// is zero.
    pub x: i32,
    /// The top edge of the captured output or window, in layout pixels. Zero for a View.
    pub y: i32,
    /// The width of what the stream shows, in layout pixels.
    pub layout_width: u32,
    /// The height of what the stream shows, in layout pixels.
    pub layout_height: u32,
    /// The width of the stream, in pixels.
    pub width: u32,
    /// The height of the stream, in pixels.
    pub height: u32,
}

/// Encode a `cast.start` reply the way the compositor does.
#[must_use]
pub fn cast_stream_payload(stream: &CastStream) -> Vec<u8> {
    let mut writer = Writer::new();
    writer.u32(stream.node);
    writer.u32(u32::from_be_bytes(stream.x.to_be_bytes()));
    writer.u32(u32::from_be_bytes(stream.y.to_be_bytes()));
    writer.u32(stream.layout_width);
    writer.u32(stream.layout_height);
    writer.u32(stream.width);
    writer.u32(stream.height);
    writer.finish()
}

/// Decode a `cast.start` reply.
pub fn read_cast_stream(payload: &[u8]) -> Result<CastStream, WireError> {
    let mut reader = FrameReader::new(payload);
    let node = reader.u32()?;
    let x = i32::from_be_bytes(reader.u32()?.to_be_bytes());
    let y = i32::from_be_bytes(reader.u32()?.to_be_bytes());
    let layout_width = reader.u32()?;
    let layout_height = reader.u32()?;
    let width = reader.u32()?;
    let height = reader.u32()?;
    reader.done()?;
    Ok(CastStream {
        node,
        x,
        y,
        layout_width,
        layout_height,
        width,
        height,
    })
}

/// Decode a request that names one session and nothing else: `remote.refuse`,
/// `remote.connect`, `remote.end`, `cast.start` and `cast.end`.
pub fn read_session(payload: &[u8]) -> Result<String, WireError> {
    let mut reader = FrameReader::new(payload);
    let session = reader.text()?;
    reader.done()?;
    Ok(session)
}

/// Decode a `remote.grant` request: the session and the device types the user approved,
/// as the RemoteDesktop portal's own bitmask (1 keyboard, 2 pointer, 4 touch screen).
pub fn read_remote_grant(payload: &[u8]) -> Result<(String, u32), WireError> {
    let mut reader = FrameReader::new(payload);
    let session = reader.text()?;
    let devices = reader.u32()?;
    reader.done()?;
    Ok((session, devices))
}

/// Decode a `cast.grant` request: the session and the source the user approved.
pub fn read_cast_grant(payload: &[u8]) -> Result<(String, CastSource), WireError> {
    let mut reader = FrameReader::new(payload);
    let session = reader.text()?;
    let source = match reader.u8()? {
        CAST_SOURCE_OUTPUT => CastSource::Output(reader.u64()?),
        CAST_SOURCE_VIEW => CastSource::View(reader.u64()?),
        CAST_SOURCE_WINDOW => CastSource::Window(reader.u64()?),
        tag => return Err(WireError::Tag(tag)),
    };
    reader.done()?;
    Ok((session, source))
}

/// Decode the reply to `remote.connect`: the path of the session's one-shot EIS socket.
pub fn read_remote_socket(payload: &[u8]) -> Result<String, WireError> {
    read_session(payload)
}

/// Encode the reply to `remote.connect` the way the compositor does.
#[must_use]
pub fn remote_socket_payload(path: &str) -> Vec<u8> {
    let mut writer = Writer::new();
    writer.text(path);
    writer.finish()
}

/// Encode a `portal.ui` reply the way the compositor does, for tests of the client's
/// routing of outcomes.
#[cfg(test)]
pub fn portal_outcome_payload(kind: &str, detail: &str) -> Vec<u8> {
    let mut writer = Writer::new();
    writer.text(kind);
    writer.text(detail);
    writer.finish()
}

/// Decode a `slot.claim` request.
pub fn read_slot_claim(payload: &[u8]) -> Result<(String, Provider), WireError> {
    let mut reader = FrameReader::new(payload);
    let slot = reader.text()?;
    let provider = Provider::parse(&reader.text()?).ok_or(WireError::Code)?;
    reader.done()?;
    Ok((slot, provider))
}

/// Decode a `slot.release` request.
pub fn read_slot_release(payload: &[u8]) -> Result<String, WireError> {
    let mut reader = FrameReader::new(payload);
    let slot = reader.text()?;
    reader.done()?;
    Ok(slot)
}

/// Decode a `config.commit` request: the document, as the runtime encoded it.
pub fn read_config_commit(payload: &[u8]) -> Result<Vec<u8>, WireError> {
    let mut reader = FrameReader::new(payload);
    let document = reader.bytes()?;
    reader.done()?;
    Ok(document)
}

/// Decode the refusal message a `config.reject` request carries.
pub fn read_config_reject(payload: &[u8]) -> Result<String, WireError> {
    let mut reader = FrameReader::new(payload);
    let message = reader.text()?;
    reader.done()?;
    Ok(message)
}

/// Decode the revision a `config.commit` reply names.
pub fn read_revision(payload: &[u8]) -> Result<u64, WireError> {
    let mut reader = FrameReader::new(payload);
    let revision = reader.u64()?;
    reader.done()?;
    Ok(revision)
}

/// Why an accepted configuration did not take effect in the running session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    /// A process reads the setting only when it starts, so the change waits for the next start.
    RestartRequired,
    /// Nothing reads the setting.
    NoEffect,
}

impl NoticeKind {
    fn tag(self) -> u8 {
        match self {
            NoticeKind::RestartRequired => 0,
            NoticeKind::NoEffect => 1,
        }
    }

    fn from_tag(tag: u8) -> Result<NoticeKind, WireError> {
        match tag {
            0 => Ok(NoticeKind::RestartRequired),
            1 => Ok(NoticeKind::NoEffect),
            other => Err(WireError::Tag(other)),
        }
    }
}

/// One setting a configuration commit accepted without applying it, as a sentence a user can read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigNotice {
    /// Why it was not applied.
    pub kind: NoticeKind,
    /// The setting and the reason, for example
    /// `compositor.renderer: restart required (the compositor reads it when it starts): ...`.
    pub text: String,
}

/// Encode the answer to `config.commit` and `config.reload`: the revision, then every setting
/// the commit accepted without applying.
pub fn committed_payload(revision: u64, notices: &[ConfigNotice]) -> Vec<u8> {
    let mut writer = Writer::new();
    writer.u64(revision);
    writer.u64(notices.len() as u64);
    for notice in notices {
        writer.u8(notice.kind.tag());
        writer.text(&notice.text);
    }
    writer.finish()
}

/// Decode the answer to `config.commit` and `config.reload`.
pub fn read_committed(payload: &[u8]) -> Result<(u64, Vec<ConfigNotice>), WireError> {
    let mut reader = FrameReader::new(payload);
    let revision = reader.u64()?;
    let count = reader.length()?;
    let mut notices = Vec::new();
    for _ in 0..count {
        let kind = NoticeKind::from_tag(reader.u8()?)?;
        let text = reader.text()?;
        notices.push(ConfigNotice { kind, text });
    }
    reader.done()?;
    Ok((revision, notices))
}

/// Decode the `config.current` reply: the revision and the document, or zeros for
/// "nothing accepted yet".
pub fn read_configuration(payload: &[u8]) -> Result<(u64, Vec<u8>), WireError> {
    let mut reader = FrameReader::new(payload);
    let revision = reader.u64()?;
    let document = reader.bytes()?;
    reader.done()?;
    Ok((revision, document))
}

/// Encode the `config.current` reply.
pub fn configuration_payload(revision: u64, document: &[u8]) -> Vec<u8> {
    let mut writer = Writer::new();
    writer.u64(revision);
    writer.bytes(document);
    writer.finish()
}

/// Decode one frame from the compositor.
///
/// `Ok(None)` is a member this build does not use, which is dropped rather than
/// reported: the version rule makes additions compatible, so a newer compositor may
/// legitimately send members an older client has never heard of.
pub fn decode(envelope: &Envelope) -> Result<Option<Incoming>, WireError> {
    if envelope.namespace != NAMESPACE {
        return Ok(None);
    }
    let payload = envelope.payload().unwrap_or(&[]);
    let incoming = match envelope.member.as_str() {
        member::OPENED => {
            let mut reader = FrameReader::new(payload);
            let revision = Revision::new(reader.u64()?);
            let view = reader.view()?;
            reader.done()?;
            Incoming::Observation(Observation::Opened { view, revision })
        }
        member::CHANGED => {
            let mut reader = FrameReader::new(payload);
            let revision = Revision::new(reader.u64()?);
            let object = ObjectId::new(reader.u64()?);
            let property = reader.text()?;
            let value = reader.value()?;
            reader.done()?;
            Incoming::Observation(Observation::Changed {
                object,
                property,
                value,
                revision,
            })
        }
        member::SIGNALLED => {
            let mut reader = FrameReader::new(payload);
            let revision = Revision::new(reader.u64()?);
            let object = ObjectId::new(reader.u64()?);
            let signal = reader.text()?;
            let fields = reader.fields()?;
            reader.done()?;
            Incoming::Observation(Observation::Signalled {
                object,
                signal,
                fields,
                revision,
            })
        }
        member::CLOSED => {
            let mut reader = FrameReader::new(payload);
            let revision = Revision::new(reader.u64()?);
            let object = ObjectId::new(reader.u64()?);
            reader.done()?;
            Incoming::Observation(Observation::Closed { object, revision })
        }
        member::OPERATION_FINISHED => {
            let mut reader = FrameReader::new(payload);
            let revision = Revision::new(reader.u64()?);
            let operation = OperationId::new(reader.u64()?);
            let object = ObjectId::new(reader.u64()?);
            let outcome = match reader.u8()? {
                0 => OperationOutcome::Done,
                1 => {
                    let code = ErrorCode::parse(&reader.text()?).ok_or(WireError::Code)?;
                    OperationOutcome::Failed(code)
                }
                2 => OperationOutcome::Value(reader.value()?),
                tag => return Err(WireError::Tag(tag)),
            };
            reader.done()?;
            Incoming::Observation(Observation::Finished {
                operation,
                object,
                outcome,
                revision,
            })
        }
        member::REQUEST_OFFERED => {
            let mut reader = FrameReader::new(payload);
            let request = RequestId::new(reader.u64()?);
            let deadline = Tick::new(reader.u64()?);
            let slot = reader.text()?;
            let title = reader.text()?;
            let message = reader.text()?;
            let subject = reader.bytes()?;
            reader.done()?;
            Incoming::Offered {
                request,
                deadline,
                slot,
                title,
                message,
                subject,
            }
        }
        member::ANSWER => {
            let mut reader = FrameReader::new(payload);
            let request = RequestId::new(reader.u64()?);
            let answer = Zeroizing::new(reader.bytes()?);
            reader.done()?;
            Incoming::Answered { request, answer }
        }
        member::REQUEST_FINISHED => {
            let mut reader = FrameReader::new(payload);
            let request = RequestId::new(reader.u64()?);
            let completion = match reader.u8()? {
                0 => RequestCompletion::Answered,
                1 => RequestCompletion::Ended,
                2 => RequestCompletion::TimedOut,
                3 => RequestCompletion::Refused(read_reason(&mut reader)?),
                tag => return Err(WireError::Tag(tag)),
            };
            reader.done()?;
            Incoming::Finished { request, completion }
        }
        _ => return Ok(None),
    };
    Ok(Some(incoming))
}

/// The payload writer.
///
/// Lengths are `u64` so encoding can never truncate, and the writer needs no
/// fallible path: everything here is a value the model already validated.
struct Writer {
    bytes: Vec<u8>,
}

impl Drop for Writer {
    // A payload can carry an answer, so the buffer is wiped even when the frame was never sent.
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.bytes);
    }
}

impl Writer {
    fn new() -> Writer {
        Writer { bytes: Vec::new() }
    }

    fn u8(&mut self, value: u8) {
        self.bytes.push(value);
    }

    fn u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.u64(bytes.len() as u64);
        self.bytes.extend_from_slice(bytes);
    }

    fn text(&mut self, text: &str) {
        self.bytes(text.as_bytes());
    }

    fn fields(&mut self, fields: &Fields) {
        self.u64(fields.len() as u64);
        for (name, value) in fields {
            self.text(name);
            self.value(value);
        }
    }

    fn view(&mut self, view: &ObjectView) {
        self.u64(view.id().get());
        self.text(view.ty().namespace());
        self.text(view.ty().name());
        self.fields(view.properties());
    }

    fn value(&mut self, value: &Value) {
        match value {
            Value::Bool(inner) => {
                self.u8(0);
                self.u8(u8::from(*inner));
            }
            Value::Int(inner) => {
                self.u8(1);
                self.bytes.extend_from_slice(&inner.to_be_bytes());
            }
            Value::Uint(inner) => {
                self.u8(2);
                self.u64(*inner);
            }
            Value::Double(inner) => {
                self.u8(3);
                self.u64(inner.to_bits());
            }
            Value::Text(inner) => {
                self.u8(4);
                self.text(inner);
            }
            Value::Bytes(inner) => {
                self.u8(5);
                self.bytes(inner);
            }
            Value::Object(inner) => {
                self.u8(6);
                self.u64(inner.get());
            }
            Value::List(inner) => {
                self.u8(7);
                self.u64(inner.len() as u64);
                for value in inner {
                    self.value(value);
                }
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        // `Writer` wipes on drop, so the buffer is moved out rather than moved from.
        std::mem::take(&mut self.bytes)
    }
}

/// The payload reader.
///
/// Every read is bounds-checked, a count never preallocates, and a decode that
/// leaves bytes behind is a refusal: a half-understood payload would silently break
/// the model's delivery rule.
struct FrameReader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> FrameReader<'a> {
    fn new(bytes: &'a [u8]) -> FrameReader<'a> {
        FrameReader { bytes, at: 0 }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], WireError> {
        let end = self.at.checked_add(count).ok_or(WireError::Truncated)?;
        let slice = self.bytes.get(self.at..end).ok_or(WireError::Truncated)?;
        self.at = end;
        Ok(slice)
    }

    /// Whether every byte has been read. A trailing optional field is present only when this is false.
    fn at_end(&self) -> bool {
        self.at == self.bytes.len()
    }

    fn u8(&mut self) -> Result<u8, WireError> {
        let byte = *self.take(1)?.first().ok_or(WireError::Truncated)?;
        Ok(byte)
    }

    fn u32(&mut self) -> Result<u32, WireError> {
        let slice = self.take(4)?;
        let array: [u8; 4] = slice.try_into().map_err(|_| WireError::Truncated)?;
        Ok(u32::from_be_bytes(array))
    }

    fn u64(&mut self) -> Result<u64, WireError> {
        let slice = self.take(8)?;
        let array: [u8; 8] = slice.try_into().map_err(|_| WireError::Truncated)?;
        Ok(u64::from_be_bytes(array))
    }

    fn length(&mut self) -> Result<usize, WireError> {
        usize::try_from(self.u64()?).map_err(|_| WireError::Truncated)
    }

    fn bytes(&mut self) -> Result<Vec<u8>, WireError> {
        let length = self.length()?;
        Ok(self.take(length)?.to_vec())
    }

    fn text(&mut self) -> Result<String, WireError> {
        let length = self.length()?;
        let slice = self.take(length)?;
        String::from_utf8(slice.to_vec()).map_err(|_| WireError::Utf8)
    }

    fn fields(&mut self) -> Result<Fields, WireError> {
        let count = self.length()?;
        let mut fields = Fields::new();
        for _ in 0..count {
            let name = self.text()?;
            let value = self.value()?;
            if fields.insert(name, value).is_some() {
                return Err(WireError::Duplicate);
            }
        }
        Ok(fields)
    }

    fn view(&mut self) -> Result<ObjectView, WireError> {
        let id = ObjectId::new(self.u64()?);
        let namespace = self.text()?;
        let name = self.text()?;
        let properties = self.fields()?;
        Ok(ObjectView::new(id, TypeKey::new(namespace, name), properties))
    }

    fn value(&mut self) -> Result<Value, WireError> {
        let value = match self.u8()? {
            0 => match self.u8()? {
                0 => Value::Bool(false),
                1 => Value::Bool(true),
                tag => return Err(WireError::Tag(tag)),
            },
            1 => {
                let slice = self.take(8)?;
                let array: [u8; 8] = slice.try_into().map_err(|_| WireError::Truncated)?;
                Value::Int(i64::from_be_bytes(array))
            }
            2 => Value::Uint(self.u64()?),
            3 => Value::Double(f64::from_bits(self.u64()?)),
            4 => Value::Text(self.text()?),
            5 => Value::Bytes(self.bytes()?),
            6 => Value::Object(ObjectId::new(self.u64()?)),
            7 => {
                let count = self.length()?;
                let mut values = Vec::new();
                for _ in 0..count {
                    values.push(self.value()?);
                }
                Value::List(values)
            }
            tag => return Err(WireError::Tag(tag)),
        };
        Ok(value)
    }

    fn done(self) -> Result<(), WireError> {
        if self.at == self.bytes.len() {
            Ok(())
        } else {
            Err(WireError::Trailing)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use gnoblin_model::OBJECT_GONE;
    use gnoblin_schema::Catalog;

    use super::*;

    fn fields(pairs: &[(&str, Value)]) -> Fields {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect()
    }

    fn view(id: u64) -> ObjectView {
        ObjectView::new(
            ObjectId::new(id),
            TypeKey::gnoblin("window"),
            fields(&[
                ("id", Value::Uint(id)),
                ("title", Value::Text("Report".to_owned())),
                ("focused", Value::Bool(true)),
                ("scale", Value::Double(1.5)),
                ("blob", Value::Bytes(vec![0, 255, 7])),
                ("parent", Value::Object(ObjectId::new(9))),
                ("list", Value::List(vec![Value::Int(-3), Value::Text("two".to_owned())])),
            ]),
        )
    }

    #[test]
    fn every_value_variant_survives_a_round_trip() {
        let encoded = fields(&[
            ("bool", Value::Bool(false)),
            ("int", Value::Int(i64::MIN)),
            ("uint", Value::Uint(u64::MAX)),
            ("double", Value::Double(-0.25)),
            ("text", Value::Text("hello".to_owned())),
            ("bytes", Value::Bytes(vec![1, 2, 3])),
            ("object", Value::Object(ObjectId::new(4))),
            ("list", Value::List(vec![Value::Bool(true)])),
        ]);
        let mut writer = Writer::new();
        writer.fields(&encoded);
        let payload = writer.finish();
        let mut reader = FrameReader::new(&payload);
        assert_eq!(reader.fields().expect("decodes"), encoded);
        reader.done().expect("nothing left over");
    }

    #[test]
    fn every_observation_survives_a_round_trip() {
        let observations = [
            Observation::Opened {
                view: view(1),
                revision: Revision::new(7),
            },
            Observation::Changed {
                object: ObjectId::new(1),
                property: "title".to_owned(),
                value: Value::Text("Renamed".to_owned()),
                revision: Revision::new(8),
            },
            Observation::Signalled {
                object: ObjectId::new(1),
                signal: "closed".to_owned(),
                fields: Fields::new(),
                revision: Revision::new(9),
            },
            Observation::Closed {
                object: ObjectId::new(1),
                revision: Revision::new(10),
            },
            Observation::Finished {
                operation: OperationId::new(3),
                object: ObjectId::new(1),
                outcome: OperationOutcome::Failed(OBJECT_GONE),
                revision: Revision::new(11),
            },
            Observation::Finished {
                operation: OperationId::new(4),
                object: ObjectId::new(1),
                outcome: OperationOutcome::Done,
                revision: Revision::new(12),
            },
            Observation::Finished {
                operation: OperationId::new(5),
                object: ObjectId::new(1),
                outcome: OperationOutcome::Value(Value::Bytes(vec![0, 1, 255])),
                revision: Revision::new(13),
            },
        ];
        for observation in observations {
            let frame = super::observation(&observation);
            assert_eq!(
                decode(&frame).expect("decodes"),
                Some(Incoming::Observation(observation))
            );
        }
    }

    #[test]
    fn a_snapshot_round_trips_with_its_revision() {
        let snapshot = Snapshot::new(Revision::new(42), vec![view(1), view(2)]);
        let decoded = read_snapshot(&snapshot_payload(&snapshot)).expect("decodes");
        assert_eq!(decoded, snapshot);
    }

    #[test]
    fn a_truncated_payload_is_refused() {
        let snapshot = Snapshot::new(Revision::new(1), vec![view(1)]);
        let payload = snapshot_payload(&snapshot);
        for cut in 0..payload.len() {
            assert!(
                read_snapshot(&payload[..cut]).is_err(),
                "a payload cut at {cut} decoded"
            );
        }
    }

    #[test]
    fn a_portal_request_round_trips_with_its_options() {
        let request = PortalRequest {
            interface: "org.freedesktop.impl.portal.FileChooser".to_owned(),
            caller: VerifiedCaller::new(4242, "org.example.App"),
            prompt: "Open a file".to_owned(),
            timeout_ms: 30_000,
            options: fields(&[
                ("multiple", Value::Bool(true)),
                ("filters", Value::List(vec![Value::Text("*.txt".to_owned())])),
            ]),
            parent_window: "wayland:0123abcd".to_owned(),
        };
        let envelope = portal_ui(7, &request);
        assert_eq!(read_portal_ui(envelope.payload().unwrap_or(&[])), Ok(request));
    }

    #[test]
    fn a_portal_request_with_no_options_round_trips() {
        let request = PortalRequest {
            interface: "org.freedesktop.impl.portal.Access".to_owned(),
            caller: VerifiedCaller::new(0, ""),
            prompt: "Allow the camera".to_owned(),
            timeout_ms: 0,
            options: Fields::new(),
            parent_window: String::new(),
        };
        let envelope = portal_ui(8, &request);
        assert_eq!(read_portal_ui(envelope.payload().unwrap_or(&[])), Ok(request));
    }

    #[test]
    fn a_truncated_portal_request_is_refused() {
        let request = PortalRequest {
            interface: "org.freedesktop.impl.portal.Access".to_owned(),
            caller: VerifiedCaller::new(7, "app"),
            prompt: "p".to_owned(),
            timeout_ms: 1,
            options: fields(&[("k", Value::Uint(1))]),
            parent_window: "x11:1a".to_owned(),
        };
        let envelope = portal_ui(9, &request);
        let payload = envelope.payload().unwrap_or(&[]);
        for cut in 0..payload.len() {
            assert!(
                read_portal_ui(&payload[..cut]).is_err(),
                "a request cut at {cut} decoded"
            );
        }
    }

    #[test]
    fn a_portal_key_and_outcome_round_trip() {
        let key = portal_key(3, "text:a", true);
        assert_eq!(
            read_portal_key(key.payload().unwrap_or(&[])),
            Ok(("text:a".to_owned(), true))
        );
        let outcome = portal_outcome(3, "cancelled", "user");
        assert_eq!(
            read_portal_outcome(outcome.payload().unwrap_or(&[])),
            Ok(("cancelled".to_owned(), "user".to_owned()))
        );
    }

    #[test]
    fn trailing_bytes_are_refused() {
        let mut payload = snapshot_payload(&Snapshot::new(Revision::new(1), Vec::new()));
        payload.push(0);
        assert_eq!(read_snapshot(&payload), Err(WireError::Trailing));
    }

    #[test]
    fn an_unknown_value_tag_is_refused() {
        let payload = [9_u8];
        let mut reader = FrameReader::new(&payload);
        assert_eq!(reader.value(), Err(WireError::Tag(9)));
    }

    #[test]
    fn an_unknown_member_is_dropped_rather_than_failing() {
        let envelope = Envelope::event(NAMESPACE, "object.invented", vec![1, 2, 3]);
        assert_eq!(decode(&envelope).expect("decodes"), None);
        let other_namespace = Envelope::event("example.ext", "probe.question", Vec::new());
        assert_eq!(decode(&other_namespace).expect("decodes"), None);
    }

    #[test]
    fn a_claim_an_answer_and_an_end_round_trip() {
        let frame = claim(5, RequestId::new(2));
        assert_eq!(read_claim(frame.payload().expect("payload")), Ok(RequestId::new(2)));

        for answer in [vec![7, 8], Vec::new()] {
            let frame = self::answer(6, RequestId::new(2), &answer);
            assert_eq!(
                read_answer(frame.payload().expect("payload")),
                Ok((RequestId::new(2), Zeroizing::new(answer)))
            );
        }

        for reason in [
            None,
            Some(DeclineReason::Locked),
            Some(DeclineReason::Denied),
            Some(DeclineReason::Unavailable),
        ] {
            let frame = decline(7, RequestId::new(2), reason);
            assert_eq!(
                read_decline(frame.payload().expect("payload")),
                Ok((RequestId::new(2), reason))
            );
        }
    }

    #[test]
    fn a_subscribe_and_a_call_round_trip() {
        for filter in [Filter::All, Filter::Object(ObjectId::new(3))] {
            let frame = subscribe(1, filter);
            assert_eq!(read_subscribe(frame.payload().expect("payload")), Ok(filter));
        }
        let arguments = fields(&[("force", Value::Bool(true))]);
        let frame = call(2, ObjectId::new(3), "focus", &arguments);
        assert_eq!(
            read_call(frame.payload().expect("payload")),
            Ok((ObjectId::new(3), "focus".to_owned(), arguments))
        );
    }

    #[test]
    fn an_offer_and_a_finish_round_trip() {
        let frame = offer(
            1,
            RequestId::new(2),
            Tick::new(500),
            "auth.polkit",
            "Authentication required",
            "Authenticate to run /usr/bin/mount",
            b"com.example.app",
        );
        assert_eq!(
            decode(&frame).expect("decodes"),
            Some(Incoming::Offered {
                request: RequestId::new(2),
                deadline: Tick::new(500),
                slot: "auth.polkit".to_owned(),
                title: "Authentication required".to_owned(),
                message: "Authenticate to run /usr/bin/mount".to_owned(),
                subject: b"com.example.app".to_vec(),
            })
        );
        let frame = finished(RequestId::new(2), RequestCompletion::TimedOut);
        assert_eq!(
            decode(&frame).expect("decodes"),
            Some(Incoming::Finished {
                request: RequestId::new(2),
                completion: RequestCompletion::TimedOut
            })
        );
    }

    #[test]
    fn the_offer_request_round_trips_its_proposition() {
        let frame = request_offer(1, "auth.polkit", "Title", "Message", b"com.example.app", 30_000);
        assert_eq!(
            read_offer(frame.payload().expect("payload")),
            Ok((
                "auth.polkit".to_owned(),
                "Title".to_owned(),
                "Message".to_owned(),
                b"com.example.app".to_vec(),
                30_000
            ))
        );
        assert!(
            !frame.is_sensitive(),
            "a proposition is what the provider draws, not a secret"
        );
    }

    #[test]
    fn a_slot_claim_and_a_release_round_trip() {
        let frame = slot_claim(1, "auth.polkit", Provider::Plugin);
        assert_eq!(
            read_slot_claim(frame.payload().expect("payload")),
            Ok(("auth.polkit".to_owned(), Provider::Plugin))
        );
        let frame = slot_claim(2, "prompt.secret", Provider::Services);
        assert_eq!(
            read_slot_claim(frame.payload().expect("payload")),
            Ok(("prompt.secret".to_owned(), Provider::Services))
        );
        let frame = slot_release(3, "auth.polkit");
        assert_eq!(
            read_slot_release(frame.payload().expect("payload")),
            Ok("auth.polkit".to_owned())
        );
    }

    #[test]
    fn a_configuration_commit_and_its_answer_round_trip() {
        let document = br#"{"input":{"repeat-delay":250}}"#.to_vec();
        let frame = config_commit(1, &document);
        assert_eq!(
            read_config_commit(frame.payload().expect("payload")),
            Ok(document.clone())
        );
        assert!(!frame.is_sensitive(), "a configuration document is not a secret");

        let payload = configuration_payload(7, &document);
        assert_eq!(read_configuration(&payload), Ok((7, document)));
        assert_eq!(read_configuration(&configuration_payload(0, &[])), Ok((0, Vec::new())));
    }

    #[test]
    fn a_commit_answer_carries_the_revision_and_what_was_not_applied() {
        let notices = vec![
            ConfigNotice {
                kind: NoticeKind::RestartRequired,
                text: "compositor.renderer: restart required".to_owned(),
            },
            ConfigNotice {
                kind: NoticeKind::NoEffect,
                text: "compositor.debug: no effect".to_owned(),
            },
        ];
        let payload = committed_payload(4, &notices);
        assert_eq!(read_committed(&payload), Ok((4, notices)));
        assert_eq!(read_committed(&committed_payload(9, &[])), Ok((9, Vec::new())));
        // A bare revision, which is what the answer was before it carried notices, is refused.
        assert!(read_committed(&4_u64.to_be_bytes()).is_err());
    }

    #[test]
    fn an_answer_to_an_offered_request_is_flagged_and_redacts() {
        // The failure this prevents: the answer to a prompt travels back to the host
        // that offered it on a member the schema does not mark secret, so a log or
        // `gnoblinctl ipc dump` keeps the passphrase.
        const SECRET: &[u8] = b"hunter2";
        let frame = answered(RequestId::new(2), SECRET);
        assert_eq!(frame.member, member::ANSWER);
        assert!(frame.is_sensitive(), "the schema marks the answer field secret");
        assert_eq!(frame.redact().payload().map(<[u8]>::to_vec), Some(Vec::new()));
        assert_eq!(
            decode(&frame).expect("decodes"),
            Some(Incoming::Answered {
                request: RequestId::new(2),
                answer: Zeroizing::new(SECRET.to_vec())
            })
        );
    }

    const SECRET: &[u8] = b"hunter2";

    #[test]
    fn the_writer_wipes_its_buffer_and_finish_moves_it_out() {
        // `finish` moves the bytes out with `mem::take`, so the writer keeps an empty
        // buffer and its drop wipes nothing it no longer owns.
        let mut writer = Writer::new();
        writer.bytes.extend_from_slice(SECRET);
        let out = writer.finish();
        assert_eq!(out, SECRET, "finish returns what was written");
    }

    #[test]
    fn zeroizing_an_answer_buffer_clears_the_secret() {
        // The wipe the `Writer` drop relies on: a zeroized buffer holds no secret bytes.
        let mut buffer = SECRET.to_vec();
        zeroize::Zeroize::zeroize(&mut buffer);
        assert!(buffer.iter().all(|byte| *byte == 0), "every byte is cleared");
    }

    #[test]
    fn an_answer_is_not_printed_by_debug() {
        let answer = Incoming::Answered {
            request: RequestId::new(2),
            answer: Zeroizing::new(SECRET.to_vec()),
        };
        let rendered = format!("{answer:?}");
        // A derived `Debug` on the bytes prints them as decimal, which is what must not appear.
        assert!(
            !rendered.contains("104, 117"),
            "Debug must not print the answer bytes: {rendered}"
        );
        assert!(
            rendered.contains("7 bytes redacted"),
            "Debug shows the length: {rendered}"
        );
    }

    #[test]
    fn an_answer_frame_is_flagged_and_redacted_by_the_schema() {
        // The schema marks `request.answer` secret, so the generated table flags
        // every frame that carries an answer and redaction drops its bytes. This is
        // the property that keeps a prompt answer out of a log or a frame dump, and
        // it holds because this layer names the member the schema declares.
        let frame = answer(6, RequestId::new(2), b"hunter2");
        assert!(
            frame.is_sensitive(),
            "an answer carries secret material and must be flagged"
        );
        assert_eq!(
            frame.redact().payload().map(<[u8]>::to_vec),
            Some(Vec::new()),
            "redaction keeps the routing fields and drops the answer"
        );
    }

    #[test]
    fn a_decline_frame_is_not_flagged() {
        // Ending a request carries no value, so the frame is readable: the schema
        // marks no field of `request.end` secret, and the generated table agrees.
        let frame = decline(1, RequestId::new(2), None);
        assert_eq!(frame.member, member::DECLINE);
        assert!(!frame.is_sensitive(), "a declined request carries nothing secret");
        assert_eq!(frame.redact(), frame, "redaction leaves it alone");
        assert_eq!(
            read_decline(frame.payload().expect("payload")),
            Ok((RequestId::new(2), None))
        );
    }

    #[test]
    fn an_empty_answer_is_an_answer_not_a_decline() {
        // The failure this prevents: treating zero bytes as "no answer". An empty
        // answer is consent with no content, it travels on `request.answer` (which
        // is flagged), and it decodes to an empty value rather than to an end.
        let request = RequestId::new(4);
        let frame = answer(1, request, &[]);
        assert_eq!(frame.member, member::ANSWER, "an empty answer is an answer");
        assert!(frame.is_sensitive(), "the member is still the secret one");
        assert_eq!(
            read_answer(frame.payload().expect("payload")),
            Ok((request, Zeroizing::new(Vec::new())))
        );
        assert_eq!(
            read_decline(decline(1, request, None).payload().expect("payload")),
            Ok((request, None))
        );
        assert_ne!(
            member::ANSWER,
            member::DECLINE,
            "the outcomes are different members, not different bytes"
        );
    }

    #[test]
    fn a_claim_frame_is_not_flagged() {
        // The other half of the rule: claiming names a request and nothing else, so
        // a dump of it is useful for debugging.
        assert!(!claim(1, RequestId::new(2)).is_sensitive());
        assert!(!offer(1, RequestId::new(2), Tick::new(500), "auth.polkit", "t", "m", &[]).is_sensitive());
    }

    #[test]
    fn a_request_answer_is_flagged_sensitive_and_redacts() {
        // The failure mode: a prompt's password travels in an answer, the layer is
        // not an object member, and nothing flags the frame, so a log keeps the
        // bytes. `request.answer` is a schema member with a
        // secret field, so the envelope the client builds is flagged and the one
        // thing that may be shown loses the payload.
        const SECRET: &[u8] = b"hunter2";
        let frame = self::answer(6, RequestId::new(2), SECRET);
        assert_eq!(frame.member, member::ANSWER);
        assert!(frame.is_sensitive(), "an answer carries secret material");

        let payload = frame.payload().expect("payload");
        assert!(
            payload.windows(SECRET.len()).any(|window| window == SECRET),
            "the flag is what protects the bytes, not the encoding"
        );

        let redacted = frame.redact();
        assert!(redacted.is_sensitive(), "a redacted frame stays marked");
        assert_eq!(redacted.payload(), Some(&b""[..]));
        assert_eq!(redacted.member, member::ANSWER, "the routing fields survive");
    }

    #[test]
    fn a_finished_request_is_not_flagged() {
        // Only the frame that carries the answer is secret, so the completion every
        // subscriber sees stays readable.
        let frame = finished(RequestId::new(2), RequestCompletion::Answered);
        assert!(!frame.is_sensitive());
        assert_eq!(frame, frame.redact());
    }

    #[test]
    fn the_request_members_are_the_schema_members() {
        // The member paths on this layer are the schema's, not this file's opinion: a
        // rename in request.toml that this crate misses would silently stop flagging
        // answers, which is the failure the whole table exists to prevent.
        let catalog = Catalog::load_dir_except(
            Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../gnoblin-schema/schema")),
            &["tree"],
        )
        .expect("the checked-in schema loads");
        let namespace = gnoblin_schema::Namespace::parse(NAMESPACE).expect("namespace");
        let request = catalog
            .objects(&namespace)
            .find(|object| object.name == "request")
            .expect("the schema declares the request object");

        let claimed: Vec<&str> = request.methods.iter().map(|method| method.name.as_str()).collect();
        assert_eq!(
            claimed,
            vec!["claim", "answer", "decline"],
            "the methods this layer serves"
        );
        let signalled: Vec<&str> = request.signals.iter().map(|signal| signal.name.as_str()).collect();
        assert_eq!(signalled, vec!["offered", "finished"], "the signals this layer serves");

        for (object, member, path) in [
            ("request", "claim", member::CLAIM),
            ("request", "answer", member::ANSWER),
            ("request", "decline", member::DECLINE),
            ("request", "offered", member::REQUEST_OFFERED),
            ("request", "finished", member::REQUEST_FINISHED),
        ] {
            assert_eq!(gnoblin_schema::proto::member_path(object, member), path);
        }

        let answered = request
            .methods
            .iter()
            .find(|method| method.name == "answer")
            .expect("answer is declared");
        assert!(answered.is_sensitive(), "an answer field is secret");
    }

    /// A `cast.grant` names an output, a View or a window, and a tag this build does not know is refused rather than
    /// guessed at: a View's node id or a window's identity is never read as an output number.
    #[test]
    fn a_cast_grant_carries_an_output_a_view_or_a_window_and_refuses_any_other_tag() {
        let view = (1 << 32) | 0x102;
        for source in [
            CastSource::Output(3),
            CastSource::Output(OUTPUT_FIRST),
            CastSource::View(view),
            CastSource::Window(5),
            CastSource::Window(u64::MAX),
        ] {
            let envelope = cast_grant(7, "/session/1", source);
            let payload = envelope.payload().expect("a request carries its payload");
            assert_eq!(
                read_cast_grant(payload).expect("the payload decodes"),
                ("/session/1".to_owned(), source)
            );
        }
        let mut writer = Writer::new();
        writer.text("/session/1");
        writer.u8(9);
        writer.u64(1);
        assert_eq!(read_cast_grant(&writer.finish()), Err(WireError::Tag(9)));
    }

    /// The reply to `cast.start` carries where the stream sits in the layout and how large that is there, apart from
    /// the stream's own pixel size: a window at a negative origin and an output at a scale of two both round-trip.
    #[test]
    fn a_cast_stream_reply_carries_the_layout_place_and_extent_and_the_pixel_size() {
        let window = CastStream {
            node: 41,
            x: -120,
            y: 36,
            layout_width: 640,
            layout_height: 480,
            width: 1280,
            height: 960,
        };
        assert_eq!(
            read_cast_stream(&cast_stream_payload(&window)).expect("the reply decodes"),
            window
        );
        let mut short = cast_stream_payload(&window);
        short.truncate(short.len() - 4);
        assert!(
            read_cast_stream(&short).is_err(),
            "a reply short of its last field is refused"
        );
    }

    /// `output.add` carries the size and scale, its answer one row; `output.list` answers every row in order; a short
    /// payload is refused rather than read as zeros.
    #[test]
    fn the_output_members_carry_their_numbers_and_rows() {
        let add = output_add(3, 1280, 800, 150);
        assert_eq!(add.member, member::OUTPUT_ADD);
        assert_eq!(
            read_output_add(add.payload().expect("a payload")).expect("decodes"),
            (1280, 800, 150)
        );
        let remove = output_remove(4, 7);
        assert_eq!(
            read_output_remove(remove.payload().expect("a payload")).expect("decodes"),
            7
        );
        let added = OutputRow {
            number: 2,
            connector: "HEADLESS-3".to_owned(),
            object: 0,
        };
        assert_eq!(read_output_added(&output_added_payload(&added)), Ok(added.clone()));
        let rows = vec![
            OutputRow {
                number: 0,
                connector: "HEADLESS-1".to_owned(),
                object: 12,
            },
            added,
        ];
        assert_eq!(read_output_list(&output_list_payload(&rows)), Ok(rows.clone()));
        assert_eq!(read_output_list(&output_list_payload(&[])), Ok(Vec::new()));
        let mut short = output_list_payload(&rows);
        short.truncate(short.len() - 8);
        assert!(
            read_output_list(&short).is_err(),
            "a row short of its object is refused"
        );
        let mut writer = Writer::new();
        writer.u32(1280);
        assert!(
            read_output_add(&writer.finish()).is_err(),
            "a size with no height is refused"
        );
    }

    /// Each plugin's row comes back as it was sent, a failed one with its error.
    #[test]
    fn the_plugin_list_carries_each_row() {
        let rows = vec![
            PluginRow {
                name: "window-frames".to_owned(),
                state: "running".to_owned(),
                source: "bundled".to_owned(),
                path: "/usr/lib64/gnoblin/plugins/libwindow_frames.so".to_owned(),
                generation: 3,
                error: String::new(),
                status: "generation 3 is running\n2 reload(s) committed, 0 failed\n".to_owned(),
                kind: "native".to_owned(),
            },
            PluginRow {
                name: "clock".to_owned(),
                state: "crashed".to_owned(),
                source: "path".to_owned(),
                path: "/x/clock.py".to_owned(),
                generation: 0,
                error: "it exited with code 1; starting again in 1 s".to_owned(),
                status: String::new(),
                kind: "python".to_owned(),
            },
        ];
        assert_eq!(
            read_plugin_list(&plugin_list_payload(&rows)).expect("the answer decodes"),
            rows
        );
    }

    #[test]
    fn a_plugin_call_carries_the_name_and_every_argument_and_its_answer_the_words() {
        let args = vec!["Volume 40%".to_owned(), "40".to_owned(), String::new()];
        let request = plugin_call(7, "osd::show", &args);
        assert_eq!(request.member, member::PLUGIN_CALL);
        assert_eq!(
            read_plugin_call(request.payload().expect("a payload")).expect("the request decodes"),
            ("osd::show".to_owned(), args)
        );
        assert_eq!(
            read_plugin_call_answer(&plugin_call_payload("shown")).expect("the answer decodes"),
            "shown"
        );
    }
}
