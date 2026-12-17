//! The compositor's half of the program plugin bridge: each program plugin's process, its socket and the generation it runs as.
//!
//! A program plugin runs as a process of its own and calls the plugin API over a socket (`gnoblin-bridge-client` is the program's
//! half; its `DESIGN.md` has the protocol). Here, on the plugin host thread:
//!
//! - [`ProgramPlugin::start`] makes a socket pair and a staged generation of the plugin, and starts the program through this bridge's
//!   process table with its end of the pair as descriptor 3 (`GNOBLIN_PLUGIN_FD=3`), its name (`GNOBLIN_PLUGIN_NAME`) and the
//!   language SDKs' homes on `PYTHONPATH` and `NODE_OPTIONS` (`gnoblin_plugin_lookup::program_environment`).
//! - The link's reader thread keeps what the program sends and wakes the host thread with a job posted to the bridge's own context,
//!   which never retires; the job ([`serve_all`]) answers `Hello` with `Welcome`, replays each `Call` against the real tables with the
//!   program's context (`serve`), and keeps `Ready`, the answers and the notifications. The host thread never waits for a program:
//!   the writer thread sends what it queues.
//! - [`ProgramPlugin::poll`], between turns of the dispatch loop, commits a generation that said `Ready` within 5 s (activating it, or
//!   taking over from the one that serves, as a native reload does), and retires a generation whose process ended or broke the protocol.
//! - Callbacks cross as proxies (`proxy`); an export is answered later, within 2 s ([`export_asker`]).

#![allow(unsafe_code)]

mod libraries;
mod link;
mod proxy;
mod serve;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use gnoblin_bridge_client::wire::{
    self, Failure, Message, NAMESPACES, Payload, Reader, Res, Value, WireError, Writer, kind, op,
};
use gnoblin_core_abi::{self as abi, GnoblinCtx, GnoblinObjectApi};
use gnoblin_object::Val;
use gnoblin_plugin_host::generation::PluginRef;
use gnoblin_plugin_host::process::{Inherit, ProcessExit, Processes, SpawnOptions};
use gnoblin_plugin_lookup::{Environment, FoundPlugin, Source};

use self::link::{Incoming, Link};
use crate::guard::{last_error, set_code_error, set_error};
use crate::plugin_exports::{Answer, RemoteExport};
use crate::registry::{self, HOST};
use crate::table::API;
use crate::{catalog, log};

/// How long a program has to say `Ready` after it starts.
const READY_WITHIN: Duration = Duration::from_secs(5);
/// How long a program that was told to stop may run on before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(2);
/// How long an export of a program has to answer.
const EXPORT_WITHIN: Duration = Duration::from_secs(2);
/// How long the host waits for a program's answer to an implemented method or a closure that returns a value, serving the program's
/// own calls meanwhile ([`await_answer`]).
pub(crate) const ANSWER_WITHIN: Duration = Duration::from_millis(250);
/// Missed export deadlines that kill a program, within [`MISSES_WITHIN`].
const MISSES: usize = 3;
const MISSES_WITHIN: Duration = Duration::from_secs(30);
/// How long the end of a program's socket may come before the end of its process is heard of, before it counts alone.
const CLOSED_GRACE: Duration = Duration::from_secs(1);

/// The generation the bridge posts its jobs to: its own context, which never retires.
static OWNER: AtomicU64 = AtomicU64::new(0);
/// The generation the bridge's job is posted to and has not run in yet, 0 when none: a wake posts again only for another
/// generation. A bridge belongs to the thread that made it, and its job runs on that thread: a job posted to the bridge of a thread
/// that has ended never runs, and must not stop the wakes of the bridge made after it from posting its job.
static SCHEDULED: AtomicU64 = AtomicU64::new(0);

/// Wakes the plugin host thread to serve the programs: posts the bridge's job, once until it runs. Any thread.
fn wake() {
    let owner = OWNER.load(Ordering::Acquire);
    if owner != 0
        && SCHEDULED.swap(owner, Ordering::AcqRel) != owner
        && !registry::post_job(owner, "program plugins", Box::new(serve_all))
    {
        let _ = SCHEDULED.compare_exchange(owner, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

/// Why a generation's program is gone, or must go.
#[derive(Clone)]
struct Gone {
    why: String,
    /// Whether starting the program again may help: not after a refused handshake.
    restart: bool,
}

/// One generation of a program plugin: its process and its socket.
pub(crate) struct Gen {
    pub(crate) ctx: GnoblinCtx,
    pub(crate) generation: u64,
    pub(crate) link: Arc<Link>,
    process: u64,
    welcomed: Cell<bool>,
    ready: RefCell<Option<Result<(), String>>>,
    gone: RefCell<Option<Gone>>,
    /// When the socket closed, while the end of the process is not heard of yet.
    closed: Cell<Option<Instant>>,
    deadline: Instant,
    tables: RefCell<[Option<&'static GnoblinObjectApi>; 3]>,
    misses: RefCell<VecDeque<Instant>>,
}

thread_local! {
    /// The catalog hashes of the libraries a program has opened: what each later `Welcome` says.
    static HASHES: Cell<[u64; 3]> = const { Cell::new([0; 3]) };
}

impl Gen {
    /// The object table of namespace `index` this generation opened.
    pub(crate) fn table(&self, index: u8) -> Option<&'static GnoblinObjectApi> {
        self.tables.borrow().get(usize::from(index)).copied().flatten()
    }

    /// Opens namespace `index` for this generation: the core's model, or std or services for its context.
    pub(crate) fn open(&self, index: u8) -> Result<&'static GnoblinObjectApi, i32> {
        if let Some(table) = self.table(index) {
            return Ok(table);
        }
        let Some(name) = NAMESPACES.get(usize::from(index)).copied() else {
            set_code_error(abi::E_NO_SUCH_MEMBER, format!("object_api: no namespace {index}"));
            return Err(abi::E_NO_SUCH_MEMBER);
        };
        let table = if index == 0 {
            crate::object::api_of(name).map_err(|reason| {
                set_code_error(abi::E_NO_SUCH_MEMBER, reason);
                abi::E_NO_SUCH_MEMBER
            })?
        } else {
            let library = libraries::library(index).map_err(|why| {
                set_code_error(abi::E_LOAD, format!("object_api: {name}: {why}"));
                abi::E_LOAD
            })?;
            library
                .object_api(self.ctx, name)
                .inspect_err(|_| set_error(library.last_error()))?
        };
        self.tables.borrow_mut()[usize::from(index)] = Some(table);
        HASHES.with(|hashes| {
            let mut known = hashes.get();
            known[usize::from(index)] = table.catalog_hash;
            hashes.set(known);
        });
        Ok(table)
    }

    /// The text of the last failure of namespace `index`'s table: its words as data, else the library's last error.
    pub(crate) fn object_error(&self, index: u8, failure: &Failure) -> String {
        if failure.kind != 0 {
            return if failure.target.is_empty() {
                failure.words.clone()
            } else {
                format!("{}: {}", failure.target, failure.words)
            };
        }
        if index == 0 {
            last_error()
        } else {
            libraries::library(index).map_or_else(|why| why, libraries::Library::last_error)
        }
    }

    /// The program must go: the first reason is kept.
    fn fail(&self, why: String, restart: bool) {
        let mut gone = self.gone.borrow_mut();
        if gone.is_none() {
            *gone = Some(Gone { why, restart });
        }
    }

    /// Why the program is gone, once it is.
    fn gone(&self) -> Option<Gone> {
        if let Some(closed) = self.closed.get()
            && closed.elapsed() >= CLOSED_GRACE
        {
            self.fail("it closed the bridge".to_owned(), true);
        }
        self.gone.borrow().clone()
    }

    /// A missed export deadline: the third within 30 s kills the program.
    /// The program missed a deadline (`what` says which, as in "its exports missed their 2 s deadline"): the third within 30 s
    /// stops it as hung.
    fn missed(&self, now: Instant, what: &str) {
        let mut misses = self.misses.borrow_mut();
        misses.retain(|at| now.duration_since(*at) < MISSES_WITHIN);
        misses.push_back(now);
        if misses.len() >= MISSES {
            drop(misses);
            self.fail(format!("{what} {MISSES} times within 30 s"), true);
        }
    }
}

/// An export call waiting for a program's answer.
struct Waiting {
    answer: Answer,
    name: String,
    generation: u64,
    deadline: Instant,
}

/// Everything the bridge has, on the plugin host thread.
struct Bridge {
    processes: Processes,
    gens: BTreeMap<GnoblinCtx, Rc<Gen>>,
    /// Programs told to stop, and when each is killed if it has not exited.
    stopping: Vec<(u64, Instant)>,
    exports: HashMap<u64, Waiting>,
}

thread_local! {
    static BRIDGE: RefCell<Option<Bridge>> = const { RefCell::new(None) };
}

/// Runs `f` on the bridge, making it (and its own context) on first use.
fn with<R>(f: impl FnOnce(&mut Bridge) -> R) -> R {
    BRIDGE.with(|bridge| {
        let mut bridge = bridge.borrow_mut();
        let bridge = bridge.get_or_insert_with(|| {
            let ctx = registry::new_context("program plugins", 0);
            if let Err(error) = registry::activate(ctx) {
                log::error!("the program plugin bridge's context did not activate: {error}");
            }
            OWNER.store(registry::generation_of(ctx).unwrap_or(0), Ordering::Release);
            Bridge {
                processes: Processes::waking(wake),
                gens: BTreeMap::new(),
                stopping: Vec::new(),
                exports: HashMap::new(),
            }
        });
        f(bridge)
    })
}

/// The bridge's job: serve what every program sent, and hear which programs ended. Plugin host thread.
fn serve_all() {
    SCHEDULED.store(0, Ordering::Release);
    let gens: Vec<Rc<Gen>> = BRIDGE.with(|bridge| {
        bridge
            .borrow()
            .as_ref()
            .map(|bridge| bridge.gens.values().cloned().collect())
            .unwrap_or_default()
    });
    for program in gens {
        serve_gen(&program);
    }
    drain_exits();
}

/// How long until the first moment the bridge has to act with nothing sent to it: a program told to stop that is killed when its grace
/// runs out, an export call that ran out of time, and a program whose socket closed that counts as gone once [`CLOSED_GRACE`] has passed.
/// `None` when there is none. What a program sends, and the end of its process, post the bridge's job ([`wake`]) and need no deadline.
/// The host loop sleeps no longer than this.
pub(crate) fn next_deadline() -> Option<Duration> {
    if BRIDGE.with(|bridge| bridge.borrow().is_none()) {
        return None;
    }
    let now = Instant::now();
    with(|bridge| {
        let stopping = bridge.stopping.iter().map(|(_, at)| *at);
        let exports = bridge.exports.values().map(|waiting| waiting.deadline);
        // A program already counted gone waits for the host loop to retire it, not for a deadline.
        let closed = bridge
            .gens
            .values()
            .filter(|program| program.gone.borrow().is_none())
            .filter_map(|program| program.closed.get().map(|at| at + CLOSED_GRACE));
        stopping.chain(exports).chain(closed).min()
    })
    .map(|at| at.saturating_duration_since(now))
}

/// Each turn of the plugin host's loop: serves what waits, kills what is overdue and answers the export calls that ran out of time.
pub(crate) fn tick() {
    if BRIDGE.with(|bridge| bridge.borrow().is_none()) {
        return;
    }
    serve_all();
    let now = Instant::now();
    let expired: Vec<Waiting> = with(|bridge| {
        let overdue: Vec<u64> = bridge
            .stopping
            .iter()
            .filter(|(_, at)| now >= *at)
            .map(|(process, _)| *process)
            .collect();
        for process in overdue {
            let _ = bridge.processes.kill(process, "kill");
        }
        bridge.stopping.retain(|(_, at)| now < *at);
        let late: Vec<u64> = bridge
            .exports
            .iter()
            .filter(|(_, waiting)| now >= waiting.deadline)
            .map(|(token, _)| *token)
            .collect();
        late.into_iter()
            .filter_map(|token| bridge.exports.remove(&token))
            .collect()
    });
    for waiting in expired {
        let program = with(|bridge| {
            bridge
                .gens
                .values()
                .find(|program| program.generation == waiting.generation)
                .cloned()
        });
        if let Some(program) = program {
            program.missed(
                now,
                &format!("its exports missed their {} s deadline", EXPORT_WITHIN.as_secs()),
            );
        }
        let plugin = crate::plugin_exports::holder_name(waiting.generation);
        (waiting.answer)(Err(format!(
            "the export {} of the plugin {plugin} did not answer within {} s",
            waiting.name,
            EXPORT_WITHIN.as_secs()
        )));
    }
    proxy::forget_dead_asks();
}

/// Hears which programs ended.
fn drain_exits() {
    let ended = with(|bridge| {
        let ended = bridge.processes.drain();
        let mut gens = Vec::new();
        for (process, exit) in ended {
            bridge.stopping.retain(|(stopping, _)| *stopping != process);
            if let Some(program) = bridge.gens.values().find(|program| program.process == process) {
                gens.push((Rc::clone(program), exit));
            }
        }
        gens
    });
    for (program, exit) in ended {
        program.fail(exit_words(&exit), true);
    }
}

fn exit_words(exit: &ProcessExit) -> String {
    match (&exit.exit_code, &exit.signal) {
        (Some(code), _) => format!("it exited with code {code}"),
        (None, Some(signal)) => format!("it was ended by the signal {signal}"),
        (None, None) => "it ended".to_owned(),
    }
}

thread_local! {
    /// The context of the program whose message the host thread is handling, 0 when none: an ask of that program's own callback
    /// made from inside it cannot be answered until the message is, so it is not waited for.
    static SERVING: Cell<GnoblinCtx> = const { Cell::new(0) };
}

/// Handles one message of `program`, as the program it is from.
fn handle_as(program: &Gen, message: Message) {
    let outer = SERVING.with(|serving| serving.replace(program.ctx));
    let handled = handle(program, message);
    SERVING.with(|serving| serving.set(outer));
    if let Err(error) = handled {
        program.fail(format!("it sent what the bridge cannot read: {error}"), true);
    }
}

/// Waits until the program of `ctx` answers the ask `token`, or `ANSWER_WITHIN` passes, handling everything else it sends meanwhile
/// (its calls into the session above all, which its answer may wait for). `Some(true)` when it answered, `Some(false)` when it did
/// not in time, which counts toward the three misses that stop a hung program. `None` when it was not waited for: the ask was made
/// while the program's own message is handled (the program waits for that message's reply first), or the program is gone.
pub(crate) fn await_answer(ctx: GnoblinCtx, token: u64) -> Option<bool> {
    if SERVING.with(Cell::get) == ctx {
        return None;
    }
    let program = BRIDGE.with(|bridge| {
        bridge
            .try_borrow()
            .ok()
            .and_then(|bridge| bridge.as_ref().and_then(|bridge| bridge.gens.get(&ctx).cloned()))
    });
    let program = program?;
    let until = Instant::now() + ANSWER_WITHIN;
    while program.gone.borrow().is_none() {
        let mut incoming = program.link.wait_incoming(until).into_iter();
        if incoming.as_slice().is_empty() {
            log::info!(
                generation = program.generation,
                "a program plugin did not answer within {} ms; the session asks it again",
                ANSWER_WITHIN.as_millis()
            );
            program.missed(
                Instant::now(),
                &format!(
                    "its implemented methods missed their {} ms deadline",
                    ANSWER_WITHIN.as_millis()
                ),
            );
            return Some(false);
        }
        while let Some(item) = incoming.next() {
            match item {
                Incoming::Message(message) => handle_as(&program, message),
                // The end of the program is the regular serve's to hear, in order.
                ended => {
                    program.link.put_back(std::iter::once(ended).chain(incoming).collect());
                    return Some(proxy::is_answered(token));
                }
            }
            if proxy::is_answered(token) {
                program.link.put_back(incoming.collect());
                return Some(true);
            }
        }
    }
    Some(proxy::is_answered(token))
}

/// Serves what the program of `program` sent.
fn serve_gen(program: &Gen) {
    for incoming in program.link.take_incoming() {
        if program.gone.borrow().is_some() {
            continue;
        }
        match incoming {
            Incoming::Message(message) => handle_as(program, message),
            Incoming::Closed(why) => {
                log::debug!(generation = program.generation, "a program's bridge closed: {why}");
                if program.closed.get().is_none() {
                    program.closed.set(Some(Instant::now()));
                }
            }
            Incoming::Malformed(error) => program.fail(format!("it sent what the bridge cannot read: {error}"), true),
        }
    }
    if program.link.overflowed() {
        program.fail(
            format!(
                "it stopped reading its socket: more than {} MiB waited for it",
                link::OUTBOX_LIMIT >> 20
            ),
            true,
        );
    }
}

/// One message of the program of `program`.
fn handle(program: &Gen, message: Message) -> Res<()> {
    match message {
        Message::Hello {
            major,
            minor,
            abi_major,
            abi_minor,
            name,
        } => {
            if program.welcomed.get() {
                return Err(WireError("a second hello".to_owned()));
            }
            let refused = if major != wire::MAJOR {
                Some(format!(
                    "the program speaks bridge protocol {major}.{minor}; this compositor speaks {}.{}",
                    wire::MAJOR,
                    wire::MINOR
                ))
            } else if abi_major != abi::ABI_MAJOR {
                Some(format!(
                    "the program was built for plugin ABI {abi_major}.{abi_minor}; this compositor serves {}.{}",
                    abi::ABI_MAJOR,
                    abi::ABI_MINOR
                ))
            } else {
                None
            };
            if let Some(reason) = refused {
                program.link.send(&Message::Refused { reason: reason.clone() });
                program.fail(reason, false);
                return Ok(());
            }
            log::debug!(generation = program.generation, "a program says hello as {name}");
            let hashes = HASHES.with(Cell::get);
            // Both sides speak the smaller minor. The protocol's own minor is the smallest there is while it is 0, which makes the
            // comparison constant for now; it is the rule for every minor.
            #[allow(clippy::unnecessary_min_or_max)]
            let common = minor.min(wire::MINOR);
            program.link.send(&Message::Welcome {
                minor: common,
                ctx: program.ctx,
                api_size: API.size,
                abi_minor: abi::ABI_MINOR,
                hashes: [catalog::CATALOG_HASH, hashes[1], hashes[2]],
                block: crate::plugin_config::block(program.ctx)
                    .unwrap_or_default()
                    .into_bytes(),
            });
            program.welcomed.set(true);
        }
        Message::Call { seq, op, args } => {
            if !program.welcomed.get() {
                return Err(WireError("a call before hello".to_owned()));
            }
            if let Some(reply) = serve::call(program, seq, op, &args)? {
                program.link.send(&reply);
            }
        }
        Message::Ready { rc, error } => {
            let outcome = if rc == abi::E_OK {
                Ok(())
            } else if error.is_empty() {
                Err(format!(
                    "its entry function failed with {}",
                    crate::guard::code_name(rc)
                ))
            } else {
                Err(format!("its entry function failed: {error}"))
            };
            *program.ready.borrow_mut() = Some(outcome);
        }
        Message::Notify { op, args } => notify(program, op, &args)?,
        Message::Answer { token, rc, value } => {
            if !proxy::answered(token, rc, value.clone()) {
                export_answered(program, token, rc, value);
            }
        }
        other => {
            return Err(WireError(format!(
                "a program sent {other:?}, which only the compositor sends"
            )));
        }
    }
    Ok(())
}

/// A notification of the program of `program`: a line of its log, a panic it caught, a reload or an exit it asks for. The context it names
/// is the program's own, which the bridge uses whatever the frame says.
fn notify(program: &Gen, op: u16, args: &[u8]) -> Res<()> {
    let mut r = Reader::new(args);
    let _ctx = r.u64()?;
    // SAFETY (each call): the core's own table, on the plugin host thread, with the program's context and text that lives for the call.
    unsafe {
        match op {
            op::LOG => {
                let (level, text) = (r.u32()?, r.bytes()?);
                (API.log)(program.ctx, level, text.as_ptr(), text.len());
            }
            op::REPORT_PANIC => {
                let text = r.bytes()?;
                (API.report_panic)(program.ctx, text.as_ptr(), text.len());
            }
            op::REQUEST_RELOAD => {
                (API.request_reload)(program.ctx);
            }
            op::REQUEST_EXIT => {
                let code = r.i32()?;
                (API.request_exit)(program.ctx, code);
            }
            other => return Err(WireError(format!("no notification has the operation {other}"))),
        }
    }
    r.end()
}

/// How an export of the program of `program`, its callback `id`, is asked.
pub(crate) fn export_asker(program: &Gen, id: u64, name: &str) -> RemoteExport {
    let link = Arc::clone(&program.link);
    let generation = program.generation;
    let name = name.to_owned();
    Arc::new(move |values: &[Val], answer: Answer| ask_export(&link, id, generation, &name, values, answer))
}

fn ask_export(link: &Link, id: u64, generation: u64, name: &str, values: &[Val], answer: Answer) {
    let args: Result<Vec<Value>, String> = values.iter().map(serve::wire_value).collect();
    let args = match args {
        Ok(args) => args,
        Err(error) => {
            answer(Err(format!(
                "the arguments of {name} cannot reach a program plugin: {error}"
            )));
            return;
        }
    };
    let token = proxy::next_token();
    let sent = link.send(&Message::Invoke {
        id,
        kind: kind::INVOKE,
        token,
        payload: Payload::Invoke { member: 0, args }.encode(),
    });
    if !sent {
        let plugin = crate::plugin_exports::holder_name(generation);
        answer(Err(format!(
            "the plugin {plugin} cannot be asked for {name}: it is not reading its socket"
        )));
        return;
    }
    let waiting = Waiting {
        answer,
        name: name.to_owned(),
        generation,
        deadline: Instant::now() + EXPORT_WITHIN,
    };
    with(|bridge| bridge.exports.insert(token, waiting));
}

/// The program of `program` answered the export call `token`.
fn export_answered(program: &Gen, token: u64, rc: i32, value: Value) {
    let waiting = with(|bridge| match bridge.exports.get(&token) {
        Some(waiting) if waiting.generation == program.generation => bridge.exports.remove(&token),
        _ => None,
    });
    let Some(waiting) = waiting else {
        return;
    };
    let value = serve::plain_values(&[value]).map(|mut values| values.pop().unwrap_or(Val::None));
    (waiting.answer)(crate::plugin_exports::rendered(
        &waiting.name,
        waiting.generation,
        rc,
        value,
    ));
}

/// A program's `export_call`: answered when the export answers, which may be later.
pub(crate) fn export_call(program: &Gen, seq: u32, name: &[u8], values: Vec<Value>) -> Option<Message> {
    let failed = |rc: i32, error: String| {
        Some(Message::Reply {
            seq,
            rc,
            out: Vec::new(),
            error,
            failure: Failure::default(),
        })
    };
    let Ok(name) = String::from_utf8(name.to_vec()) else {
        return failed(abi::E_ERR, "E_ERR: export_call: a name that is not UTF-8".to_owned());
    };
    let values = match serve::plain_values(&values) {
        Ok(values) => values,
        Err(error) => return failed(abi::E_TYPE, format!("E_TYPE: export_call: {error}")),
    };
    let link = Arc::clone(&program.link);
    let answer: Answer = Box::new(move |result| {
        let reply = match result {
            Ok(words) => {
                let mut out = Writer::new();
                out.str(&words);
                Message::Reply {
                    seq,
                    rc: abi::E_OK,
                    out: out.finish(),
                    error: String::new(),
                    failure: Failure::default(),
                }
            }
            Err(words) => Message::Reply {
                seq,
                rc: abi::E_ERR,
                out: Vec::new(),
                error: format!("E_ERR: export_call: {words}"),
                failure: Failure::default(),
            },
        };
        link.send(&reply);
    });
    crate::plugin_exports::call_later(&name, &values, Some(program.generation), answer);
    None
}

/// What [`ProgramPlugin::poll`] has to say.
pub(crate) enum Event {
    /// A generation took over with none serving: the plugin runs.
    Started(u64),
    /// A reload's generation took over from the one that served.
    Reloaded(u64),
    /// The program cannot start, and starting it again would not help: no interpreter, or a refused handshake.
    Failed(String),
    /// The generation that served ended, or the one that started with none serving did not get to serve: it retired, and the plugin
    /// starts again after a back-off.
    Crashed(String),
    /// A reload's generation did not take over: the one that serves keeps serving.
    ReloadFailed(String),
}

/// One program plugin: the generation that serves, and the one that is starting.
pub(crate) struct ProgramPlugin {
    plugin: PluginRef,
    path: PathBuf,
    /// The session's environment, which says where the language SDKs are (see `gnoblin_plugin_lookup::program_environment`).
    environment: Environment,
    serving: Option<Rc<Gen>>,
    staging: Option<Rc<Gen>>,
    starts: u32,
}

impl ProgramPlugin {
    /// The program plugin `plugin`, run from `path` (a file or a directory) in the session's `environment`.
    pub(crate) fn new(plugin: PluginRef, path: impl Into<PathBuf>, environment: Environment) -> ProgramPlugin {
        ProgramPlugin {
            plugin,
            path: path.into(),
            environment,
            serving: None,
            staging: None,
            starts: 0,
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn set_path(&mut self, path: &Path) {
        path.clone_into(&mut self.path);
    }

    /// The context and the generation number that serve.
    pub(crate) fn current(&self) -> Option<(GnoblinCtx, u64)> {
        self.serving.as_ref().map(|program| (program.ctx, program.generation))
    }

    /// Whether a generation is starting.
    pub(crate) fn starting(&self) -> bool {
        self.staging.is_some()
    }

    /// Starts the program in a staged generation, beside the one that serves (a reload) or alone. Returns the generation; it serves once
    /// [`poll`](Self::poll) says so.
    ///
    /// # Errors
    ///
    /// The program cannot be started: its file is not a program, its interpreter is missing, or the process could not start.
    pub(crate) fn start(&mut self) -> Result<u64, String> {
        if let Some(staged) = self.staging.take() {
            retire(&staged);
        }
        let kind = gnoblin_plugin_lookup::kind_of(&self.path)
            .filter(|kind| kind.is_program())
            .ok_or_else(|| format!("{} is not a program plugin", self.path.display()))?;
        let command = gnoblin_plugin_lookup::program_command(&FoundPlugin {
            path: self.path.clone(),
            source: Source::Path,
            kind,
            replaces: Vec::new(),
        })?;
        let argv = command
            .argv
            .into_iter()
            .map(|arg| {
                arg.into_string()
                    .map_err(|arg| format!("{} is not UTF-8", arg.display()))
            })
            .collect::<Result<Vec<String>, String>>()?;
        let (link, theirs) = Link::open(wake).map_err(|error| format!("cannot make the bridge's socket: {error}"))?;
        let mut options = SpawnOptions {
            cwd: Some(command.cwd),
            inherit: Some(Inherit::new(theirs, wire::INHERITED_FD)),
            ..SpawnOptions::default()
        };
        options
            .env
            .insert(wire::FD_VARIABLE.to_owned(), wire::INHERITED_FD.to_string());
        options
            .env
            .insert(wire::NAME_VARIABLE.to_owned(), self.plugin.name.clone());
        for (name, value) in
            gnoblin_plugin_lookup::program_environment(&self.environment, |name| std::env::var_os(name))
        {
            let value = value
                .into_string()
                .map_err(|value| format!("{name}={} is not UTF-8", value.display()))?;
            options.env.insert(name.to_owned(), value);
        }
        let plugin = &self.plugin;
        let path = self.path.display().to_string();
        let starts = self.starts;
        let started = with(|bridge| {
            let ctx = registry::new_plugin_context(plugin, &path, starts);
            match bridge.processes.spawn(&argv, &options) {
                Ok(started) => {
                    let program = Rc::new(Gen {
                        ctx,
                        generation: registry::generation_of(ctx).unwrap_or(0),
                        link,
                        process: started.id,
                        welcomed: Cell::new(false),
                        ready: RefCell::new(None),
                        gone: RefCell::new(None),
                        closed: Cell::new(None),
                        deadline: Instant::now() + READY_WITHIN,
                        tables: RefCell::new([None; 3]),
                        misses: RefCell::new(VecDeque::new()),
                    });
                    bridge.gens.insert(ctx, Rc::clone(&program));
                    Ok(program)
                }
                Err(error) => {
                    registry::finish_retire(ctx);
                    Err(format!("{}: {}", argv.join(" "), error.message))
                }
            }
        })?;
        self.starts += 1;
        let generation = started.generation;
        self.staging = Some(started);
        Ok(generation)
    }

    /// Stops the program: the one that serves ends (its shutdown hooks run and it is told to stop, then killed if it runs on) and
    /// retires; one that is starting is abandoned. Returns how many registrations were removed.
    pub(crate) fn stop(&mut self) -> usize {
        let mut removed = 0;
        if let Some(staged) = self.staging.take() {
            removed += retire(&staged);
        }
        if let Some(serving) = self.serving.take() {
            HOST.ending(serving.generation, None);
            HOST.run_shutdown_hooks(serving.generation);
            removed += stop(&serving);
        }
        removed
    }

    /// When a program that is starting must have said it is ready, if it has not yet: the host loop wakes then to count it failed.
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        let staged = self.staging.as_ref()?;
        (staged.ready.borrow().is_none() && staged.gone.borrow().is_none()).then_some(staged.deadline)
    }

    /// What happened since the last call: a generation that took over, a start that failed, a program that ended.
    pub(crate) fn poll(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        if let Some(staged) = self.staging.clone() {
            let reload = self.serving.is_some();
            let outcome = match staged.gone() {
                Some(gone) => Some(Err(gone)),
                None => match staged.ready.borrow_mut().take() {
                    Some(Ok(())) => Some(Ok(())),
                    Some(Err(why)) => Some(Err(Gone { why, restart: true })),
                    None if Instant::now() >= staged.deadline => Some(Err(Gone {
                        why: format!("it did not say it was ready within {} s", READY_WITHIN.as_secs()),
                        restart: true,
                    })),
                    None => None,
                },
            };
            match outcome {
                Some(Ok(())) => {
                    self.staging = None;
                    events.push(self.commit(staged));
                }
                Some(Err(gone)) => {
                    self.staging = None;
                    retire(&staged);
                    events.push(if reload {
                        Event::ReloadFailed(gone.why)
                    } else if gone.restart {
                        Event::Crashed(gone.why)
                    } else {
                        Event::Failed(gone.why)
                    });
                }
                None => {}
            }
        }
        if let Some(serving) = self.serving.clone()
            && let Some(gone) = serving.gone()
        {
            self.serving = None;
            let removed = retire(&serving);
            let why = format!("{} ({removed} registrations removed)", gone.why);
            events.push(if gone.restart {
                Event::Crashed(why)
            } else {
                Event::Failed(why)
            });
        }
        events
    }

    /// The staged generation `new` said it is ready: it takes over.
    fn commit(&mut self, new: Rc<Gen>) -> Event {
        let Some(old) = self.serving.take() else {
            return match registry::activate(new.ctx) {
                Ok(()) => {
                    let generation = new.generation;
                    self.serving = Some(new);
                    Event::Started(generation)
                }
                Err(error) => {
                    retire(&new);
                    Event::Crashed(error)
                }
            };
        };
        if let Err(why) = HOST.vet(new.generation) {
            retire(&new);
            self.serving = Some(old);
            return Event::ReloadFailed(why);
        }
        // The order of a native reload's commit: the old generation ends while what it registered is in place, the new one takes over,
        // then the old one retires.
        HOST.ending(old.generation, Some(new.generation));
        HOST.run_shutdown_hooks(old.generation);
        if let Err(error) = registry::activate(new.ctx) {
            log::error!(
                generation = new.generation,
                "a program's generation did not take over: {error}"
            );
        }
        stop(&old);
        let generation = new.generation;
        self.serving = Some(new);
        Event::Reloaded(generation)
    }
}

/// Forgets `program`: its socket closes once nothing holds it, and the export calls it did not answer are told it stopped.
fn forget(program: &Gen) -> Vec<Waiting> {
    with(|bridge| {
        bridge.gens.remove(&program.ctx);
        let tokens: Vec<u64> = bridge
            .exports
            .iter()
            .filter(|(_, waiting)| waiting.generation == program.generation)
            .map(|(token, _)| *token)
            .collect();
        tokens
            .into_iter()
            .filter_map(|token| bridge.exports.remove(&token))
            .collect()
    })
}

fn tell_stopped(waiting: Vec<Waiting>) {
    for waiting in waiting {
        let plugin = crate::plugin_exports::holder_name(waiting.generation);
        (waiting.answer)(Err(format!(
            "the plugin {plugin} stopped before {} answered",
            waiting.name
        )));
    }
}

/// Tells the program of `program` to stop, retires the generation and kills the program if it runs on past the grace.
fn stop(program: &Gen) -> usize {
    program.link.send(&Message::Stop);
    program.link.close();
    let waiting = forget(program);
    let removed = registry::finish_retire(program.ctx);
    with(|bridge| bridge.stopping.push((program.process, Instant::now() + STOP_GRACE)));
    tell_stopped(waiting);
    removed
}

/// Kills the program of `program` at once and retires its generation, running no shutdown hook: one that never took over, ended, broke the
/// protocol or hangs.
fn retire(program: &Gen) -> usize {
    program.link.close();
    let waiting = forget(program);
    with(|bridge| {
        let _ = bridge.processes.kill(program.process, "kill");
    });
    let removed = registry::finish_retire(program.ctx);
    tell_stopped(waiting);
    removed
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;
    use crate::tests::serial;

    const GRACE: Duration = Duration::from_millis(200);

    /// The host loop sleeps no longer than `next_deadline`, so the bridge acts on time with no turn: the deadline is there while a
    /// program that was told to stop has its grace, it is zero once the grace is out (the loop must not sleep), and it is gone once
    /// the tick has acted.
    #[test]
    fn a_program_told_to_stop_is_a_deadline_for_the_host_loop_until_the_tick_kills_it() {
        let _serial = serial();
        crate::host::reset_session();
        assert_eq!(next_deadline(), None, "no bridge, no deadline");
        with(|bridge| bridge.stopping.push((u64::MAX, Instant::now() + GRACE)));
        let wait = next_deadline().expect("the grace is a deadline");
        assert!(wait > Duration::ZERO && wait <= GRACE, "{wait:?}");
        std::thread::sleep(GRACE + Duration::from_millis(50));
        assert_eq!(next_deadline(), Some(Duration::ZERO), "overdue: the loop must act now");
        tick();
        assert_eq!(next_deadline(), None, "the kill was done and the deadline is gone");
        assert!(with(|bridge| bridge.stopping.is_empty()));
    }

    /// An export call nobody answers is a deadline too: the tick answers it with the error and the deadline goes.
    #[test]
    fn an_export_call_that_is_not_answered_is_a_deadline_and_is_answered_late_by_the_tick() {
        let _serial = serial();
        crate::host::reset_session();
        let (answered, received) = mpsc::channel();
        with(|bridge| {
            bridge.exports.insert(
                1,
                Waiting {
                    answer: Box::new(move |outcome| {
                        let _ = answered.send(outcome);
                    }),
                    name: "export".to_owned(),
                    generation: u64::MAX,
                    deadline: Instant::now() + GRACE,
                },
            );
        });
        let wait = next_deadline().expect("the call's deadline");
        assert!(wait > Duration::ZERO && wait <= GRACE, "{wait:?}");
        std::thread::sleep(GRACE + Duration::from_millis(50));
        tick();
        let outcome = received.try_recv().expect("the tick answered the call");
        let error = outcome.expect_err("an error");
        assert!(error.contains("did not answer within"), "{error}");
        assert_eq!(next_deadline(), None);
    }

    /// A job posted to the bridge of a thread that has ended never runs. The bridge made after it must still post its own job, so
    /// the end of its program is heard on its own thread.
    #[test]
    fn a_job_left_for_the_bridge_of_an_ended_thread_does_not_hold_back_the_next_bridge() {
        let _serial = serial();
        crate::host::reset_session();
        std::thread::spawn(|| {
            with(|_| ());
            wake();
        })
        .join()
        .expect("the earlier bridge's thread");
        let owner = with(|bridge| {
            bridge
                .processes
                .spawn(&["true".to_owned()], &SpawnOptions::default())
                .expect("the program starts");
            OWNER.load(Ordering::Acquire)
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while with(|bridge| bridge.processes.running()) > 0 {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            registry::HOST
                .dispatch(owner, u32::try_from(left.as_millis()).unwrap_or(u32::MAX))
                .expect("the bridge's generation is this thread's");
        }
        assert_eq!(
            with(|bridge| bridge.processes.running()),
            0,
            "the end of the program was not heard within 5 s: its wake posted no job to this thread's bridge"
        );
    }
}

/// What the host loop's tests put in the bridge: a process told to stop and an export call nobody answers, the state the loop has
/// deadlines for, and the limits they run to.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    pub(crate) const READY_WITHIN: Duration = super::READY_WITHIN;
    pub(crate) const STOP_GRACE: Duration = super::STOP_GRACE;
    pub(crate) const EXPORT_WITHIN: Duration = super::EXPORT_WITHIN;
    pub(crate) const CLOSED_GRACE: Duration = super::CLOSED_GRACE;

    /// Starts `argv` as a process of the bridge and marks it told to stop, as stopping a program does: the tick kills it once its grace
    /// has passed. Returns when that is.
    pub(crate) fn process_told_to_stop(argv: &[&str]) -> Instant {
        let argv: Vec<String> = argv.iter().map(|arg| (*arg).to_owned()).collect();
        let at = Instant::now() + STOP_GRACE;
        with(|bridge| {
            let started = bridge
                .processes
                .spawn(&argv, &SpawnOptions::default())
                .expect("the process starts");
            bridge.stopping.push((started.id, at));
        });
        at
    }

    /// An export call nobody answers: the tick answers it with an error once its time has passed. Returns when that is.
    pub(crate) fn unanswered_export(answer: Answer) -> Instant {
        let deadline = Instant::now() + EXPORT_WITHIN;
        with(|bridge| {
            bridge.exports.insert(
                1,
                Waiting {
                    answer,
                    name: "export".to_owned(),
                    generation: u64::MAX,
                    deadline,
                },
            );
        });
        deadline
    }

    /// How many processes the bridge runs.
    pub(crate) fn processes_running() -> usize {
        with(|bridge| bridge.processes.running())
    }
}
