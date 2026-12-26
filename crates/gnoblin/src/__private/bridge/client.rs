//! The program's end of the socket: the handshake, calls and their replies, and running what the host sends.
//!
//! One thread, the one that called [`connect`], is the plugin thread: it makes every call that waits for a reply, and runs every
//! callback. A call writes its frame and reads until its reply comes; what else arrives meanwhile is kept, and the next
//! [`dispatch`] runs it, so no callback ever runs inside a call. Other threads may log, post and ask for a reload or an exit: those
//! frames need no reply.
#![allow(unsafe_code)]

use core::ffi::c_void;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::thread::ThreadId;

use crate::abi::{
    self as abi, GnoblinAnswerFn, GnoblinApi, GnoblinClaimFn, GnoblinClosure, GnoblinDropFn, GnoblinEvent,
    GnoblinEventFn, GnoblinExitFn, GnoblinInvokeFn, GnoblinNodeEvent, GnoblinNodeFn, GnoblinObjectApi, GnoblinPostFn,
    GnoblinShutdownFn, GnoblinTimerFn, GnoblinValue,
};
use rustix::event::{EventfdFlags, PollFd, PollFlags, epoll, eventfd, poll};
use rustix::time::Timespec;

use crate::bridge::raw::{self, Arena, Closures, RawClosure};
use crate::bridge::wire::{self, Failure, Frames, Message, Payload, Reader, Value, Writer};

/// Everything of the connection another thread may touch.
pub(crate) struct Shared {
    socket: OwnedFd,
    /// One frame on the socket at a time, from whichever thread.
    write: Mutex<()>,
    /// Readable while a post or a kept frame waits: what the wake set holds beside the socket.
    event: OwnedFd,
    /// The wake set: the socket and `event`.
    epoll: OwnedFd,
    posts: Mutex<VecDeque<Post>>,
    thread: ThreadId,
    /// The generation the host made for this program.
    pub(crate) ctx: u64,
    /// The function table, in the connection's one `static`, so a reference to it lasts as long as the process.
    pub(crate) api: GnoblinApi,
    pub(crate) objects: [GnoblinObjectApi; 3],
    /// The catalog hashes of the host's libraries.
    pub(crate) hashes: [u64; 3],
    /// The host's ABI minor.
    pub(crate) abi_minor: u32,
}

/// A post another thread queued: `f(user)` on the plugin thread. The program's context lives as long as its connection, so a post
/// always runs and its `drop_user` is never owed.
struct Post {
    f: GnoblinPostFn,
    user: usize,
}

static SHARED: OnceLock<Shared> = OnceLock::new();

/// The connection, once [`connect`] made it.
pub(crate) fn shared() -> Option<&'static Shared> {
    SHARED.get()
}

/// A callback of the program that the host holds a proxy of.
#[derive(Clone, Copy)]
pub(crate) enum Callback {
    Shutdown(GnoblinShutdownFn),
    Event(GnoblinEventFn),
    Node(GnoblinNodeFn),
    Answer(GnoblinAnswerFn),
    Claim(GnoblinClaimFn),
    Timer(GnoblinTimerFn),
    Exit(GnoblinExitFn),
    Invoke(GnoblinInvokeFn),
    Config(GnoblinShutdownFn),
}

/// One callback and the `user` it runs with.
#[derive(Clone, Copy)]
pub(crate) struct Local {
    pub(crate) callback: Callback,
    pub(crate) user: usize,
    pub(crate) drop_user: Option<GnoblinDropFn>,
}

/// The callbacks the host holds, by remote id.
#[derive(Default)]
struct Locals {
    next: u64,
    held: HashMap<u64, Local>,
    /// The callbacks the call in flight hands over: the host holds them once the call succeeded.
    pending: Vec<(u64, Local)>,
}

/// What only the plugin thread touches.
struct Client {
    frames: Frames,
    inbox: VecDeque<Message>,
    seq: u32,
    stopped: bool,
    /// The plugin's block of `config.kdl`: the welcome's, then each `Config`'s.
    block: Vec<u8>,
}

thread_local! {
    static CLIENT: RefCell<Option<Client>> = const { RefCell::new(None) };
    static LOCALS: RefCell<Locals> = RefCell::new(Locals::default());
    static LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
    static LAST_FAILURE: RefCell<Failure> = RefCell::new(Failure::default());
}

/// Sets the last-error text of this thread.
pub(crate) fn set_last_error(text: String) {
    LAST_ERROR.with(|last| *last.borrow_mut() = text);
}

/// The last-error text of this thread.
pub(crate) fn last_error() -> String {
    LAST_ERROR.with(|last| last.borrow().clone())
}

/// The last failure of an object table on this thread, as data.
pub(crate) fn last_failure() -> Failure {
    LAST_FAILURE.with(|last| last.borrow().clone())
}

/// The symbolic name of an error code (`E_STALE`).
pub(crate) fn code_name(code: i32) -> &'static str {
    abi::types::CONSTS
        .iter()
        .find(|constant| constant.name.starts_with("E_") && constant.value == i128::from(code))
        .map_or("E_ERR", |constant| constant.name)
}

/// Fails with `code` and a last error that says why.
pub(crate) fn refuse(code: i32, text: impl Into<String>) -> i32 {
    set_last_error(format!("{}: {}", code_name(code), text.into()));
    code
}

/// Forgets what an operation queued to hand over before it reached its call: an operation that fails before it calls the host
/// hands nothing over, and the plugin still owns each `user`. Every table function starts with it.
pub(crate) fn discard_pending() {
    LOCALS.with(|locals| locals.borrow_mut().pending.clear());
}

/// A call's outcome: its code and its out-parameters.
pub(crate) struct Reply {
    pub(crate) rc: i32,
    pub(crate) out: Vec<u8>,
}

impl Reply {
    fn failed(rc: i32) -> Reply {
        Reply { rc, out: Vec::new() }
    }

    /// A reader over the out-parameters.
    pub(crate) fn reader(&self) -> Reader<'_> {
        Reader::new(&self.out)
    }
}

/// Connects to the host over the inherited socket: says hello with `name` (the environment's [`wire::NAME_VARIABLE`] when `None`) and
/// takes the welcome. The calling thread becomes the plugin thread. Returns the context of the generation the host made.
///
/// # Errors
///
/// There is no inherited socket, the host refused the program, or the socket failed: the text says which.
pub fn connect(name: Option<&str>) -> Result<u64, String> {
    if SHARED.get().is_some() {
        return Err("the program is connected already".to_owned());
    }
    let fd = std::env::var(wire::FD_VARIABLE).map_err(|_| {
        format!(
            "{} is not set: a program plugin is started by Gnoblin, from a block of config.kdl that names it",
            wire::FD_VARIABLE
        )
    })?;
    let fd: i32 = fd
        .parse()
        .map_err(|_| format!("{}={fd} is not a descriptor number", wire::FD_VARIABLE))?;
    let name = match name {
        Some(name) => name.to_owned(),
        None => std::env::var(wire::NAME_VARIABLE).map_err(|_| format!("{} is not set", wire::NAME_VARIABLE))?,
    };
    // The descriptor is ours from here: the host gave it, nothing else in the process knows it, and it must not reach a program this
    // one starts.
    // SAFETY: `borrow_raw` only names the number for `fcntl`, which the kernel refuses for a closed descriptor.
    rustix::io::fcntl_getfd(unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) })
        .map_err(|error| format!("{}={fd} is not an open descriptor: {error}", wire::FD_VARIABLE))?;
    // SAFETY: `fd` is open (checked above) and inherited for this purpose alone; this takes it over once.
    let socket = unsafe { OwnedFd::from_raw_fd(fd) };
    let _ = rustix::io::fcntl_setfd(&socket, rustix::io::FdFlags::CLOEXEC);
    write_frame(
        &socket,
        &Message::Hello {
            major: wire::MAJOR,
            minor: wire::MINOR,
            abi_major: abi::ABI_MAJOR,
            abi_minor: abi::ABI_MINOR,
            name,
        },
    )?;
    let mut frames = Frames::new();
    let welcome = loop {
        if let Some(message) = frames.pop().map_err(|error| error.to_string())? {
            break message;
        }
        read_some(&socket, &mut frames, None)?;
    };
    let (ctx, api_size, abi_minor, hashes, block) = match welcome {
        Message::Welcome {
            ctx,
            api_size,
            abi_minor,
            hashes,
            block,
            ..
        } => (ctx, api_size, abi_minor, hashes, block),
        Message::Refused { reason } => return Err(format!("the compositor refused the program: {reason}")),
        other => return Err(format!("the compositor answered hello with {other:?}")),
    };
    let event = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).map_err(|error| error.to_string())?;
    let epoll = epoll::create(epoll::CreateFlags::CLOEXEC).map_err(|error| error.to_string())?;
    epoll::add(&epoll, &socket, epoll::EventData::new_u64(1), epoll::EventFlags::IN)
        .map_err(|error| error.to_string())?;
    epoll::add(&epoll, &event, epoll::EventData::new_u64(2), epoll::EventFlags::IN)
        .map_err(|error| error.to_string())?;
    let shared = Shared {
        socket,
        write: Mutex::new(()),
        event,
        epoll,
        posts: Mutex::new(VecDeque::new()),
        thread: std::thread::current().id(),
        ctx,
        api: crate::bridge::table::table(api_size),
        objects: [0u8, 1, 2].map(|namespace| crate::bridge::object::table(namespace, hashes)),
        hashes,
        abi_minor,
    };
    if SHARED.set(shared).is_err() {
        return Err("the program is connected already".to_owned());
    }
    CLIENT.with(|client| {
        *client.borrow_mut() = Some(Client {
            frames,
            inbox: VecDeque::new(),
            seq: 0,
            stopped: false,
            block,
        });
    });
    Ok(ctx)
}

/// Tells the host the entry function finished with `rc` (and `error` when it failed): the host commits the generation, or throws it
/// away.
pub fn ready(rc: i32, error: &str) {
    send(&Message::Ready {
        rc,
        error: error.to_owned(),
    });
}

/// Whether the host stopped the program or the socket closed: the program's loop ends.
pub fn stopped() -> bool {
    CLIENT.with(|client| client.borrow().as_ref().is_none_or(|client| client.stopped))
}

/// A duplicate of the wake descriptor: readable while [`dispatch`] has something to do. The caller closes it.
///
/// # Errors
///
/// The program is not connected, or the descriptor could not be duplicated.
pub fn wake_fd() -> Result<OwnedFd, String> {
    let shared = SHARED.get().ok_or("the program is not connected")?;
    shared
        .epoll
        .as_fd()
        .try_clone_to_owned()
        .map_err(|error| error.to_string())
}

fn write_frame(socket: &OwnedFd, message: &Message) -> Result<(), String> {
    let frame = message.frame();
    let mut at = 0;
    while at < frame.len() {
        match rustix::io::write(socket, &frame[at..]) {
            Ok(0) => return Err("the compositor closed the bridge".to_owned()),
            Ok(n) => at += n,
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(format!("the bridge's socket failed: {error}")),
        }
    }
    Ok(())
}

/// Reads what the socket has into `frames`, waiting up to `timeout` (for ever when `None`) for it. `Ok(false)` when the time ran out.
fn read_some(socket: &OwnedFd, frames: &mut Frames, timeout: Option<Timespec>) -> Result<bool, String> {
    let mut fds = [PollFd::new(socket, PollFlags::IN)];
    match poll(&mut fds, timeout.as_ref()) {
        Ok(0) => return Ok(false),
        Ok(_) | Err(rustix::io::Errno::INTR) => {}
        Err(error) => return Err(format!("the bridge's socket failed: {error}")),
    }
    let mut buf = [0u8; 64 * 1024];
    match rustix::io::read(socket, &mut buf) {
        Ok(0) => Err("the compositor closed the bridge".to_owned()),
        Ok(n) => {
            frames.extend(&buf[..n]);
            Ok(true)
        }
        Err(rustix::io::Errno::INTR | rustix::io::Errno::AGAIN) => Ok(true),
        Err(error) => Err(format!("the bridge's socket failed: {error}")),
    }
}

/// Sends a frame that wants no reply, from any thread. Nothing happens when the program is not connected or the socket closed.
pub(crate) fn send(message: &Message) {
    if let Some(shared) = SHARED.get() {
        let _guard = shared.write.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = write_frame(&shared.socket, message);
    }
}

/// Marks that something waits for `dispatch`.
fn signal(shared: &Shared) {
    let _ = rustix::io::write(&shared.event, &1u64.to_ne_bytes());
}

/// Runs operation `op` with `args` on the host and waits for its reply. Plugin thread. `adopted` says, from the reply, whether the
/// host kept what the call handed over (the callbacks and closures [`hand_over`] and [`ProgramClosures`] queued).
pub(crate) fn call(op: u16, args: Writer, adopted: impl FnOnce(&Reply) -> bool) -> Reply {
    let reply = exchange(op, args.finish());
    let kept = adopted(&reply);
    LOCALS.with(|locals| {
        let mut locals = locals.borrow_mut();
        let pending = std::mem::take(&mut locals.pending);
        if kept {
            locals.held.extend(pending);
        }
    });
    reply
}

/// [`call`] for an operation whose success is a code that is not negative.
pub(crate) fn call_rc(op: u16, args: Writer) -> Reply {
    call(op, args, |reply| reply.rc >= 0)
}

fn exchange(op: u16, args: Vec<u8>) -> Reply {
    let Some(shared) = SHARED.get() else {
        return Reply::failed(refuse(abi::E_LOAD, "the program is not connected to the compositor"));
    };
    if std::thread::current().id() != shared.thread {
        return Reply::failed(refuse(
            abi::E_THREAD,
            "a program plugin calls the compositor from the thread that connected it",
        ));
    }
    let outcome = CLIENT.with(|client| {
        let mut client = client.borrow_mut();
        let client = client.as_mut().ok_or("the program is not connected")?;
        if client.stopped {
            return Err("the compositor closed the bridge".to_owned());
        }
        client.seq = client.seq.wrapping_add(1);
        let seq = client.seq;
        {
            let _guard = shared.write.lock().unwrap_or_else(PoisonError::into_inner);
            if let Err(error) = write_frame(&shared.socket, &Message::Call { seq, op, args }) {
                client.stopped = true;
                return Err(error);
            }
        }
        loop {
            match client.frames.pop() {
                Ok(Some(Message::Reply {
                    seq: answered,
                    rc,
                    out,
                    error,
                    failure,
                })) if answered == seq => return Ok((rc, out, error, failure)),
                Ok(Some(message)) => {
                    if matches!(message, Message::Stop) {
                        client.stopped = true;
                    }
                    client.inbox.push_back(message);
                    signal(shared);
                    continue;
                }
                Ok(None) => {}
                Err(error) => {
                    client.stopped = true;
                    return Err(format!("the compositor sent what the bridge cannot read: {error}"));
                }
            }
            if let Err(error) = read_some(&shared.socket, &mut client.frames, None) {
                client.stopped = true;
                return Err(error);
            }
        }
    });
    match outcome {
        Ok((rc, out, error, failure)) => {
            if rc < 0 {
                set_last_error(error);
                LAST_FAILURE.with(|last| *last.borrow_mut() = failure);
            } else {
                LAST_FAILURE.with(|last| *last.borrow_mut() = Failure::default());
            }
            Reply { rc, out }
        }
        Err(text) => Reply::failed(refuse(abi::E_ERR, text)),
    }
}

/// Queues `local` to cross with the call that is about to be made, and gives the id it crosses as.
pub(crate) fn hand_over(local: Local) -> u64 {
    LOCALS.with(|locals| {
        let mut locals = locals.borrow_mut();
        locals.next += 1;
        let id = locals.next;
        locals.pending.push((id, local));
        id
    })
}

/// The closures of the program, as they cross in values.
pub(crate) struct ProgramClosures;

/// Runs a closure of the program that came back from the host by its id: its `user` is the id.
unsafe extern "C" fn run_held(
    user: *mut c_void,
    member: u32,
    args: *const GnoblinValue,
    n: usize,
    out: *mut GnoblinValue,
) -> i32 {
    let held = LOCALS.with(|locals| locals.borrow().held.get(&(user as u64)).copied());
    match held {
        // SAFETY: the closure's own function, with its own `user`, and what the caller passed.
        Some(Local {
            callback: Callback::Invoke(invoke),
            user,
            ..
        }) => unsafe { invoke(user as *mut c_void, member, args, n, out) },
        _ => refuse(abi::E_STALE, "the closure was let go"),
    }
}

impl Closures for ProgramClosures {
    fn outgoing(&self, closure: &GnoblinClosure) -> Result<u64, String> {
        let invoke = closure.invoke.ok_or("a closure with no function")?;
        if std::ptr::fn_addr_eq(invoke, run_held as GnoblinInvokeFn) {
            // A closure the host gave back: it crosses as the id it already has.
            return Ok(closure.user as u64);
        }
        Ok(hand_over(Local {
            callback: Callback::Invoke(invoke),
            user: closure.user as usize,
            drop_user: closure.drop_user,
        }))
    }

    fn incoming(&self, id: u64) -> Result<RawClosure, String> {
        if LOCALS.with(|locals| locals.borrow().held.contains_key(&id)) {
            Ok((run_held, id as *mut c_void, None))
        } else {
            Err(format!("the host sent closure {id}, which the program does not hold"))
        }
    }
}

/// Runs queued posts and everything the host sent, waiting up to `timeout_ms` for the first. Returns how many callbacks ran, or a
/// negative code when the bridge closed with nothing left to run. Plugin thread.
pub fn dispatch(timeout_ms: u32) -> i32 {
    let Some(shared) = SHARED.get() else {
        return refuse(abi::E_LOAD, "the program is not connected to the compositor");
    };
    if std::thread::current().id() != shared.thread {
        return refuse(abi::E_THREAD, "dispatch runs on the thread that connected the program");
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(u64::from(timeout_ms));
    let mut ran = 0i32;
    loop {
        let mut counter = [0u8; 8];
        let _ = rustix::io::read(&shared.event, &mut counter);
        let posts: Vec<Post> = std::mem::take(&mut *shared.posts.lock().unwrap_or_else(PoisonError::into_inner)).into();
        for post in posts {
            // SAFETY: the plugin's post function with its own `user`, once.
            let _ = std::panic::catch_unwind(|| unsafe { (post.f)(post.user as *mut c_void) });
            ran = ran.saturating_add(1);
        }
        // Read what the socket has without waiting, so one turn runs everything that arrived.
        let closed = CLIENT.with(|client| {
            let mut client = client.borrow_mut();
            let Some(client) = client.as_mut() else {
                return true;
            };
            if !client.stopped {
                loop {
                    match read_some(
                        &shared.socket,
                        &mut client.frames,
                        Some(Timespec { tv_sec: 0, tv_nsec: 0 }),
                    ) {
                        Ok(true) => {}
                        Ok(false) => break,
                        Err(_) => {
                            client.stopped = true;
                            break;
                        }
                    }
                }
                loop {
                    match client.frames.pop() {
                        Ok(Some(message)) => client.inbox.push_back(message),
                        Ok(None) => break,
                        Err(_) => {
                            client.stopped = true;
                            break;
                        }
                    }
                }
            }
            client.stopped && client.inbox.is_empty()
        });
        while let Some(message) = CLIENT.with(|client| client.borrow_mut().as_mut().and_then(|c| c.inbox.pop_front())) {
            ran = ran.saturating_add(run(message));
        }
        if ran > 0 {
            return ran;
        }
        if closed {
            return refuse(abi::E_ERR, "the compositor closed the bridge");
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return 0;
        }
        let mut fds = [PollFd::new(&shared.epoll, PollFlags::IN)];
        let timeout = Timespec {
            tv_sec: i64::try_from(left.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(left.subsec_nanos()),
        };
        let _ = poll(&mut fds, Some(&timeout));
    }
}

/// Queues `f(user)` for the plugin thread's next dispatch, from any thread.
pub(crate) fn post(f: GnoblinPostFn, user: *mut c_void) -> i32 {
    let Some(shared) = SHARED.get() else {
        return refuse(abi::E_LOAD, "the program is not connected to the compositor");
    };
    shared
        .posts
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push_back(Post { f, user: user as usize });
    signal(shared);
    abi::E_OK
}

/// The plugin's block of `config.kdl` as the host last sent it.
pub(crate) fn config_block() -> Vec<u8> {
    CLIENT.with(|client| {
        client
            .borrow()
            .as_ref()
            .map(|client| client.block.clone())
            .unwrap_or_default()
    })
}

/// Runs one message the host sent. Returns 1 when a callback of the plugin ran.
fn run(message: Message) -> i32 {
    match message {
        Message::Invoke {
            id,
            kind,
            token,
            payload,
        } => invoke(id, kind, token, &payload),
        Message::Drop { id } => {
            let local = LOCALS.with(|locals| locals.borrow_mut().held.remove(&id));
            if let Some(Local {
                user,
                drop_user: Some(drop_user),
                ..
            }) = local
            {
                // SAFETY: the host let go of the callback, so its `user` is freed now, once.
                let _ = std::panic::catch_unwind(|| unsafe { drop_user(user as *mut c_void) });
            }
            0
        }
        Message::Config { block } => {
            CLIENT.with(|client| {
                if let Some(client) = client.borrow_mut().as_mut() {
                    client.block = block;
                }
            });
            0
        }
        Message::Stop => {
            CLIENT.with(|client| {
                if let Some(client) = client.borrow_mut().as_mut() {
                    client.stopped = true;
                }
            });
            0
        }
        // A reply nobody waits for, or a frame only a host sends: nothing to run.
        _ => 0,
    }
}

fn invoke(id: u64, kind: u8, token: u64, payload: &[u8]) -> i32 {
    let local = LOCALS.with(|locals| locals.borrow().held.get(&id).copied());
    let Some(local) = local else {
        if token != 0 {
            send(&Message::Answer {
                token,
                rc: abi::E_STALE,
                value: Value::Text(b"the program let go of the callback".to_vec()),
            });
        }
        return 0;
    };
    let payload = match Payload::decode(kind, payload) {
        Ok(payload) => payload,
        Err(error) => {
            set_last_error(format!(
                "E_ERR: the compositor sent a callback the bridge cannot read: {error}"
            ));
            return 0;
        }
    };
    let user = local.user as *mut c_void;
    let arena = Arena::new();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: each arm calls the plugin's callback of the kind it registered, with its `user` and a payload built for the call that
        // lives until it returns.
        unsafe {
            match (local.callback, &payload) {
                (Callback::Shutdown(f) | Callback::Config(f), _) => {
                    f(user);
                    (abi::E_OK, Value::None)
                }
                (Callback::Timer(f), _) => (f(user), Value::None),
                (Callback::Event(f), Payload::Event(event)) => {
                    let values = raw::values_to_raw(&event.values, &arena, &ProgramClosures).unwrap_or_default();
                    let raw = GnoblinEvent {
                        size: size_of::<GnoblinEvent>() as u32,
                        class: event.class,
                        signal: event.signal,
                        reserved: 0,
                        node: event.node,
                        values: values.as_ptr(),
                        n_values: values.len(),
                    };
                    (f(user, &raw const raw), Value::None)
                }
                (Callback::Node(f), Payload::Node(event)) => {
                    let value = event.value.as_ref().map(|value| {
                        raw::value_to_raw(value, &arena, &ProgramClosures).unwrap_or_else(|_| raw::none_value())
                    });
                    let raw = GnoblinNodeEvent {
                        size: size_of::<GnoblinNodeEvent>() as u32,
                        kind: event.kind,
                        class: event.class,
                        property: event.property,
                        node: event.node,
                        parent: event.parent,
                        value: value.as_ref().map_or(core::ptr::null(), core::ptr::from_ref),
                    };
                    (f(user, &raw const raw), Value::None)
                }
                (Callback::Answer(f), Payload::Answer(answer)) => {
                    let raw = raw::answer_to_raw(answer);
                    (f(user, &raw const raw), Value::None)
                }
                (Callback::Claim(f), Payload::Claim(event)) => {
                    let raw = raw::claim_event_to_raw(event);
                    (f(user, &raw const raw), Value::None)
                }
                (Callback::Exit(f), Payload::Exit(exit)) => {
                    let raw = raw::exit_to_raw(exit);
                    (f(user, &raw const raw), Value::None)
                }
                (Callback::Invoke(f), Payload::Invoke { member, args }) => {
                    let args = match raw::values_to_raw(args, &arena, &ProgramClosures) {
                        Ok(args) => args,
                        Err(error) => return (refuse(abi::E_TYPE, error), Value::None),
                    };
                    let mut out = raw::none_value();
                    let rc = f(user, *member, args.as_ptr(), args.len(), &raw mut out);
                    // The answer is lent until the next call into the plugin: it is copied now. Closures in it are the host's to hold.
                    let value = if token == 0 {
                        Value::None
                    } else {
                        let value = raw::value_from_raw(&out, &ProgramClosures).unwrap_or(Value::None);
                        LOCALS.with(|locals| {
                            let mut locals = locals.borrow_mut();
                            let pending = std::mem::take(&mut locals.pending);
                            locals.held.extend(pending);
                        });
                        value
                    };
                    (rc, value)
                }
                _ => (refuse(abi::E_TYPE, "a callback of another kind"), Value::None),
            }
        }
    }));
    let (rc, value) = outcome.unwrap_or((abi::E_PANIC, Value::None));
    if token != 0 {
        send(&Message::Answer { token, rc, value });
    }
    1
}
