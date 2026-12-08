//! The session's one table of exported functions (PluginRuntime.md section 6, "Plugin-to-plugin interaction").
//!
//! A plugin exports a function under a name it chooses (`osd::show`) with `export_register`; a `call` bind in `config.kdl` and
//! `gnoblinctl plugin call` reach it by that name. The table is the whole session's:
//!
//! - **Earlier load order holds a name.** Every plugin's claim to a name is kept. The claim of the plugin earliest in load order
//!   whose generation serves is the one a call runs; a later claim is dormant, logged once when it is made, and takes over when the
//!   holder's generation retires (it was switched off, it failed or degraded, or it reloaded without the export), which is logged
//!   too. Load order is config order, so who holds a name never depends on timing.
//! - **A claim belongs to its generation.** It is a registration of that generation: it ends with it, or with `remove`. A staged
//!   generation's claims are kept and take over at its commit, when the generation it replaced retires with its own.
//! - **Calls run on the plugin host thread.** A caller on another thread (the session socket, the compositor's keyboard) queues
//!   its call with an answer to run; the host runs it between dispatches ([`serve_queued`]), under the callback budget, and the
//!   answer goes back on the caller's channel. A name no plugin holds does nothing and says so.
//!
//! Arguments cross as text and are read as `config.kdl` reads a bare value: `true` and `false` are booleans, a whole number is an
//! integer, a number with a fraction is a double, and anything else is text.
#![allow(unsafe_code)]

use core::ffi::c_void;
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use gnoblin_core_abi::{self as abi, GnoblinCtx, GnoblinDropFn, GnoblinInvokeFn, GnoblinReg, GnoblinValue};
use gnoblin_object::Val;
use gnoblin_object::wire::{Arena, from_raw, none_value, to_raw};
use gnoblin_plugin_host::generation::{CallbackOutcome, GenerationState, PluginId};
use gnoblin_plugin_host::handle::{KIND_REG, encode};

use crate::guard::set_code_error;
use crate::registry::{self, HOST, Subscription};
use crate::{budget, log};

/// How the export of a program plugin is asked: with the arguments and where its answer goes, which is later (`crate::bridge`).
pub(crate) type RemoteExport = Arc<dyn Fn(&[Val], Answer) + Send + Sync>;

/// One plugin's claim to a name.
struct ExportClaim {
    /// Which claim it is: the key its registration's cleanup removes.
    key: u64,
    plugin: PluginId,
    generation: u64,
    invoke: GnoblinInvokeFn,
    user: usize,
    /// Set for a program plugin's export, which answers later.
    remote: Option<RemoteExport>,
}

/// The table: every claim by name, and the load order that ranks them.
#[derive(Default)]
struct ExportTable {
    next_key: u64,
    claims: BTreeMap<String, Vec<ExportClaim>>,
    /// The plugins in load order.
    order: Vec<PluginId>,
}

impl ExportTable {
    /// Where `plugin` stands in load order; a plugin the host did not order (the core's own contexts) comes last.
    fn rank(&self, plugin: PluginId) -> usize {
        self.order
            .iter()
            .position(|ordered| *ordered == plugin)
            .unwrap_or(usize::MAX)
    }

    /// The claim that holds `name`: the earliest in load order whose generation serves, then the earliest made.
    fn holder(&self, name: &str) -> Option<&ExportClaim> {
        self.first(name, |state| state == GenerationState::Active)
    }

    /// The earliest claim to `name` in load order (then the earliest made) whose generation's state passes `state`.
    fn first(&self, name: &str, state: impl Fn(GenerationState) -> bool) -> Option<&ExportClaim> {
        self.claims
            .get(name)?
            .iter()
            .filter(|claim| HOST.state_of(claim.generation).is_some_and(&state))
            .min_by_key(|claim| (self.rank(claim.plugin), claim.key))
    }

    /// The claim that will hold `name` once the generations being staged commit: what the log says holds it.
    fn coming_holder(&self, name: &str) -> Option<&ExportClaim> {
        self.first(name, |state| state != GenerationState::Retired)
    }
}

static TABLE: LazyLock<Mutex<ExportTable>> = LazyLock::new(Mutex::default);

fn table() -> MutexGuard<'static, ExportTable> {
    TABLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The name of the plugin of `generation`, as `config.kdl` names it.
fn plugin_name(generation: u64) -> String {
    HOST.info(generation)
        .map(|info| info.plugin_name.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| format!("generation {generation}"))
}

/// Ranks the claims by the plugins' load order. The plugin host calls it with the order it loads them in.
pub(crate) fn set_order(order: &[PluginId]) {
    table().order = order.to_vec();
}

/// `export_register`: adopts `user`, returning the claim's registration, or zero (with `user` not adopted and the last error set).
pub(crate) fn register(
    ctx: GnoblinCtx,
    name: &str,
    invoke: GnoblinInvokeFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    register_claim(ctx, name, invoke, user, drop_user, None)
}

/// `export_register` for a program plugin: `remote` asks the program, and `invoke`, `user` and `drop_user` are the proxy the
/// registration holds and releases.
pub(crate) fn register_remote(
    ctx: GnoblinCtx,
    name: &str,
    remote: RemoteExport,
    invoke: GnoblinInvokeFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    register_claim(ctx, name, invoke, user, drop_user, Some(remote))
}

fn register_claim(
    ctx: GnoblinCtx,
    name: &str,
    invoke: GnoblinInvokeFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
    remote: Option<RemoteExport>,
) -> GnoblinReg {
    const WHAT: &str = "export_register";
    if name.is_empty() {
        set_code_error(abi::E_ERR, format!("{WHAT}: an export needs a name"));
        return 0;
    }
    let Ok(owner) = registry::check_ctx(ctx, WHAT, true) else {
        return 0;
    };
    let plugin = registry::plugin_of(owner).unwrap_or(0);
    let key = {
        let mut table = table();
        table.next_key += 1;
        table.next_key
    };
    let removed_name = name.to_owned();
    let subscription = Subscription {
        // The claim is a registration of the generation for its lifetime and its cleanup only: no event is for it.
        matches: Box::new(|_| false),
        call: Arc::new(|_| CallbackOutcome::Handled),
        cleanup: Some(Box::new(move || remove(&removed_name, key))),
    };
    let id = match registry::subscribe(ctx, WHAT, subscription, user, drop_user) {
        Ok(id) => id,
        Err(_) => return 0,
    };
    let mut table = table();
    // Who holds the name without this claim, and whether it comes before this plugin in load order.
    let other = table
        .coming_holder(name)
        .filter(|claim| claim.plugin != plugin)
        .map(|claim| (claim.generation, table.rank(claim.plugin) < table.rank(plugin)));
    table.claims.entry(name.to_owned()).or_default().push(ExportClaim {
        key,
        plugin,
        generation: owner,
        invoke,
        user: user as usize,
        remote,
    });
    drop(table);
    let mine = plugin_name(owner);
    match other {
        Some((holder, true)) => {
            let holder = plugin_name(holder);
            log::warn!(
                plugin = mine.as_str(),
                "the export {name} of the plugin {mine} is dormant: the plugin {holder}, earlier in load order, holds it"
            );
        }
        Some((displaced, false)) => {
            let displaced = plugin_name(displaced);
            log::info!(
                plugin = mine.as_str(),
                "the plugin {mine} exports {name}, which it holds before the plugin {displaced}, later in load order, whose \
                 claim is dormant now"
            );
        }
        None => log::info!(plugin = mine.as_str(), "the plugin {mine} exports {name}"),
    }
    encode(KIND_REG, id)
}

/// A claim's registration ended: the claim goes, and the next claim in load order, if any, holds the name.
fn remove(name: &str, key: u64) {
    let mut table = table();
    // The claim that held the name before this one ended: the claim that ends is retiring, so it counts whatever its state.
    let before = table.claims.get(name).and_then(|claims| {
        claims
            .iter()
            .filter(|claim| {
                claim.key == key
                    || HOST
                        .state_of(claim.generation)
                        .is_some_and(|state| state != GenerationState::Retired)
            })
            .min_by_key(|claim| (table.rank(claim.plugin), claim.key))
            .map(|claim| (claim.key, claim.plugin, claim.generation))
    });
    let Some(claims) = table.claims.get_mut(name) else {
        return;
    };
    claims.retain(|claim| claim.key != key);
    if claims.is_empty() {
        table.claims.remove(name);
    }
    let after = table.coming_holder(name).map(|claim| (claim.plugin, claim.generation));
    drop(table);
    if let (Some((held, from_plugin, from)), Some((to_plugin, to))) = (before, after)
        && held == key
        && from_plugin != to_plugin
    {
        let (from, to) = (plugin_name(from), plugin_name(to));
        log::info!(
            plugin = to.as_str(),
            "the export {name} passes from the plugin {from} to the plugin {to}, next in load order"
        );
    }
}

/// Reads one argument as `config.kdl` reads a bare value.
fn cast(text: &str) -> Val {
    match text {
        "true" => return Val::Bool(true),
        "false" => return Val::Bool(false),
        _ => {}
    }
    if let Ok(number) = text.parse::<i64>() {
        return Val::Int(number);
    }
    match text.parse::<f64>() {
        Ok(number) if number.is_finite() && text.contains(['.', 'e', 'E']) => Val::Double(number),
        _ => Val::Text(text.to_owned()),
    }
}

/// An answer in words: text as it is, a number or a boolean as written, a list as `[a, b]`, nothing as nothing.
fn render(value: &Val) -> String {
    match value {
        Val::None => String::new(),
        Val::Bool(flag) => flag.to_string(),
        Val::Int(number) => number.to_string(),
        Val::Uint(number) => number.to_string(),
        Val::Double(number) => number.to_string(),
        Val::Text(text) => text.clone(),
        Val::List(items) => format!("[{}]", items.iter().map(render).collect::<Vec<_>>().join(", ")),
        other => format!("{other:?}"),
    }
}

/// Runs the export that holds `name` with `args`, each read as a bare value of `config.kdl`, on the plugin host thread, and says
/// what it answered. `Err` says why nothing ran, or how the export failed, with the plugin named.
#[cfg(test)]
pub(crate) fn call(name: &str, args: &[String]) -> Result<String, String> {
    call_values(name, &args.iter().map(|arg| cast(arg)).collect::<Vec<_>>())
}

/// Runs the export that holds `name` with `values` and says what it answered: what a plugin's `export_call` runs. An export of a
/// program plugin cannot answer while the caller waits, so it is refused here: [`call_later`] reaches it.
pub(crate) fn call_values(name: &str, values: &[Val]) -> Result<String, String> {
    let held = table()
        .holder(name)
        .map(|claim| (claim.invoke, claim.user, claim.generation, claim.remote.is_some()));
    let Some((invoke, user, generation, remote)) = held else {
        return Err(format!("no plugin exports {name}"));
    };
    if remote {
        return Err(format!(
            "the export {name} of the plugin {} runs in a program plugin, which answers later: a synchronous call cannot wait for \
             it (call it with `gnoblinctl plugin call` or a `call` binding)",
            plugin_name(generation)
        ));
    }
    let plugin = plugin_name(generation);
    let arena = Arena::new();
    let raws: Vec<GnoblinValue> = values.iter().map(|value| to_raw(value, &arena)).collect();
    let mut out = none_value();
    let rc = {
        let label: Arc<str> = Arc::from(format!("export {name}"));
        let _watch = budget::watch(generation, &label);
        // SAFETY: `invoke` and `user` came from one `export_register` of a generation that serves on this thread, the plugin host
        // thread. `raws` and what they point at (in `values` and `arena`) live for the whole call, and `out` is a value set to none.
        unsafe { invoke(user as *mut c_void, 0, raws.as_ptr(), raws.len(), &raw mut out) }
    };
    // SAFETY: `out` is the export's answer, lent until the next call into the plugin: it is copied now, before anything else runs.
    let answer = unsafe { from_raw(&out, false) };
    arena.finish(false);
    if rc != abi::E_OK {
        let words = match answer {
            Ok(Val::Text(words)) if !words.is_empty() => words,
            _ => format!("code {rc}"),
        };
        return Err(format!("the export {name} of the plugin {plugin} failed: {words}"));
    }
    answer.map(|value| render(&value)).map_err(|fail| {
        format!("the export {name} of the plugin {plugin} answered a value that cannot be read: {fail}")
    })
}

/// Runs the export that holds `name` with `values` and gives `answer` the outcome: at once for a native plugin's export, and when it
/// comes (or its deadline passes) for a program plugin's. `caller` is the generation of a program that calls: its own export cannot
/// answer while it waits, so that is refused at once. Plugin host thread.
pub(crate) fn call_later(name: &str, values: &[Val], caller: Option<u64>, answer: Answer) {
    let held = table()
        .holder(name)
        .map(|claim| (claim.generation, claim.remote.clone()));
    match held {
        Some((generation, Some(remote))) => {
            if caller == Some(generation) {
                answer(Err(format!(
                    "the export {name} is the calling plugin's own: it cannot answer while the plugin waits for it"
                )));
            } else {
                remote(values, answer);
            }
        }
        _ => answer(call_values(name, values)),
    }
}

/// Words for the answer of a program plugin's export `name`, as [`call_values`] gives a native one's: `rc` is its code and `value` its
/// answer.
pub(crate) fn rendered(name: &str, generation: u64, rc: i32, value: Result<Val, String>) -> Result<String, String> {
    let plugin = plugin_name(generation);
    if rc != abi::E_OK {
        let words = match value {
            Ok(Val::Text(words)) if !words.is_empty() => words,
            _ => format!("code {rc}"),
        };
        return Err(format!("the export {name} of the plugin {plugin} failed: {words}"));
    }
    value.map(|value| render(&value)).map_err(|fail| {
        format!("the export {name} of the plugin {plugin} answered a value that cannot be read: {fail}")
    })
}

/// The name of the plugin of `generation`, for the words of an answer that did not come.
pub(crate) fn holder_name(generation: u64) -> String {
    plugin_name(generation)
}

/// The plugin's exports for `gnoblinctl plugin list`: each name it claims, and who holds the ones it does not. `None` when it
/// claims none.
pub(crate) fn describe(plugin: PluginId) -> Option<String> {
    let table = table();
    let mut words = Vec::new();
    for (name, claims) in &table.claims {
        if !claims.iter().any(|claim| claim.plugin == plugin) {
            continue;
        }
        match table.holder(name) {
            Some(holder) if holder.plugin != plugin => {
                words.push(format!("{name} (dormant: held by {})", plugin_name(holder.generation)));
            }
            _ => words.push(name.clone()),
        }
    }
    (!words.is_empty()).then(|| format!("exports: {}", words.join(", ")))
}

/// What a caller on another thread is answered with.
pub(crate) type Answer = Box<dyn FnOnce(Result<String, String>) + Send>;

/// A call waiting for the plugin host thread.
struct QueuedCall {
    name: String,
    args: Vec<String>,
    answer: Answer,
}

static QUEUE: Mutex<Vec<QueuedCall>> = Mutex::new(Vec::new());

/// Queues a call of `name` with `args` for the plugin host thread, from any thread; `answer` runs on that thread with the outcome.
pub(crate) fn queue(name: String, args: Vec<String>, answer: Answer) {
    QUEUE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(QueuedCall { name, args, answer });
    crate::wake::signal();
}

/// Runs every queued call, in the order they came. Plugin host thread, between dispatches. True when one ran.
pub(crate) fn serve_queued() -> bool {
    let queued = std::mem::take(&mut *QUEUE.lock().unwrap_or_else(PoisonError::into_inner));
    let ran = !queued.is_empty();
    for QueuedCall { name, args, answer } in queued {
        let values: Vec<Val> = args.iter().map(|arg| cast(arg)).collect();
        call_later(&name, &values, None, answer);
    }
    ran
}

/// The plugin host ends: every call still queued is answered that nothing ran.
pub(crate) fn reset() {
    let queued = std::mem::take(&mut *QUEUE.lock().unwrap_or_else(PoisonError::into_inner));
    for QueuedCall { name, answer, .. } in queued {
        answer(Err(format!("the plugin host stopped before {name} ran")));
    }
}

#[cfg(test)]
mod tests {
    use core::ffi::c_void;

    use gnoblin_core_abi::{self as abi, GnoblinCtx, GnoblinMemberId, GnoblinValue};
    use gnoblin_object::wire::lend;
    use gnoblin_plugin_host::generation::GenerationInfo;
    use gnoblin_plugin_host::handle::{KIND_CTX, encode};

    use super::{HOST, Val, call, cast, describe, register, render, set_order};

    /// An active generation of `plugin`, called `name`, on this thread.
    fn open(plugin: u64, name: &str) -> GnoblinCtx {
        let id = HOST.new_generation(GenerationInfo {
            plugin,
            plugin_name: name.to_owned(),
            ..GenerationInfo::default()
        });
        let ctx = encode(KIND_CTX, id);
        crate::registry::activate(ctx).expect("the generation activates");
        ctx
    }

    /// An export that answers the text its `user` points at (a `&'static str`) and the number of arguments it was given.
    unsafe extern "C" fn answer(
        user: *mut c_void,
        _member: GnoblinMemberId,
        _args: *const GnoblinValue,
        n_args: usize,
        out: *mut GnoblinValue,
    ) -> i32 {
        // SAFETY: the tests register `user` as a pointer to a `&'static str`, and `out` is the caller's live value.
        let (who, out) = unsafe { (*user.cast::<&'static str>(), &mut *out) };
        lend(Val::Text(format!("{who} {n_args}")), out);
        abi::E_OK
    }

    static LATE: &str = "late";
    static EARLY: &str = "early";

    fn export(ctx: GnoblinCtx, name: &str, who: &'static &'static str) -> u64 {
        register(ctx, name, answer, core::ptr::from_ref(who).cast_mut().cast(), None)
    }

    #[test]
    fn the_plugin_earlier_in_load_order_holds_a_name_whenever_it_claims_it_and_the_next_takes_over_when_it_goes() {
        set_order(&[910, 911]);
        let late = open(911, "late-plugin");
        assert_ne!(export(late, "test::who", &LATE), 0);
        assert_eq!(call("test::who", &["a".to_owned()]).as_deref(), Ok("late 1"));

        // The earlier plugin claims the name after the later one did, and holds it from then on.
        let early = open(910, "early-plugin");
        assert_ne!(export(early, "test::who", &EARLY), 0);
        assert_eq!(call("test::who", &[]).as_deref(), Ok("early 0"));
        assert_eq!(describe(910).as_deref(), Some("exports: test::who"));
        assert_eq!(
            describe(911).as_deref(),
            Some("exports: test::who (dormant: held by early-plugin)")
        );

        // The holder's generation retires: the dormant claim takes over.
        crate::host::close_generation(early);
        assert_eq!(call("test::who", &[]).as_deref(), Ok("late 0"));
        assert_eq!(describe(910), None);

        // Nobody exports it any more: nothing runs, and the answer says so.
        crate::host::close_generation(late);
        let refused = call("test::who", &[]).expect_err("nobody holds the name");
        assert!(refused.contains("no plugin exports test::who"), "{refused}");

        // A claim needs a name and a live generation.
        let named = open(910, "early-plugin");
        assert_eq!(export(named, "", &EARLY), 0);
        crate::host::close_generation(named);
        assert_eq!(
            export(named, "test::late", &EARLY),
            0,
            "a retired generation claims nothing"
        );
    }

    #[test]
    fn an_argument_is_read_as_a_bare_config_value() {
        assert!(matches!(cast("true"), Val::Bool(true)));
        assert!(matches!(cast("false"), Val::Bool(false)));
        assert!(matches!(cast("40"), Val::Int(40)));
        assert!(matches!(cast("-3"), Val::Int(-3)));
        assert!(matches!(cast("0.5"), Val::Double(number) if number == 0.5));
        assert!(matches!(cast("Volume 40%"), Val::Text(text) if text == "Volume 40%"));
        assert!(
            matches!(cast("inf"), Val::Text(text) if text == "inf"),
            "only a written number is a number"
        );
        assert!(matches!(cast(""), Val::Text(text) if text.is_empty()));
    }

    #[test]
    fn an_answer_is_put_in_words() {
        assert_eq!(render(&Val::None), "");
        assert_eq!(render(&Val::Text("shown".to_owned())), "shown");
        assert_eq!(render(&Val::Int(7)), "7");
        assert_eq!(render(&Val::Bool(true)), "true");
        assert_eq!(
            render(&Val::List(vec![Val::Int(1), Val::Text("a".to_owned())])),
            "[1, a]"
        );
    }
}
