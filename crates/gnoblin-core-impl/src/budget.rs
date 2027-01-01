//! The callback budget, kept per plugin.
//!
//! Native code cannot be interrupted. A callback that runs for longer than [`CALLBACK_BUDGET`] (2 s) is therefore *observed*: a
//! watchdog thread sees it run past the budget, logs it once with the plugin, the registration and the generation, and counts a
//! **strike** against that plugin while the callback is still running, so a callback that never returns is counted all the same.
//! Each plugin has a count of its own: one plugin's slow callbacks never count against another. The policy is
//! `gnoblin_plugin_host::supervisor`'s: three strikes within 30 s latch the plugin **degraded**.
//!
//! What a strike changes:
//!
//! - It is visible: the log line, the counters of `host::budget_status(plugin)` and the plugin's row in `gnoblinctl plugin list`.
//! - **A degraded plugin is retired and restarts by itself.** The plugin host takes each plugin that latched between dispatches
//!   ([`take_degraded`]) and retires its generation, so its chords, layouts and frames go to the next plugin and its kept state
//!   stays. [`Restarts`] says when it loads again: after 1 s, then 2 s, then 4 s, or at the next `config.kdl` reload or save,
//!   whichever comes first (that restart clears the back-off). A third degradation within 30 s gives up: the plugin is `failed`
//!   until its block in `config.kdl` is edited or its watched file changes. A plugin that starts again starts with no strikes
//!   ([`restarted`]). The other plugins run on throughout.
//! - **A generation whose `init` overran [`INIT_BUDGET`] (5 s, the boot wait) does not take over a reload.** Its `init` returned,
//!   but the host thread was held that long with the old generation waiting, so the reload is abandoned (what it registered and
//!   wrote is dropped) and the last good generation keeps serving. The first generation has no predecessor, so it only strikes.
//!
//! Nothing here stops the callback: a hung callback keeps the plugin host thread, and the events of every plugin it serves with it.
//! The other plugins only wait: what the compositor has for them waits untaken for 30 s before it lets go of the host
//! (`native_plugin`'s "A call that holds the thread"), so a callback the budget strikes and that returns costs its own plugin alone.
//! One that holds the thread for longer gets every plugin let go, and they all start again when it returns. The compositor never runs
//! plugin code (section 5.4) and draws no lock screen of its own, so a locked session whose lock screen hangs stays locked behind its
//! cover with every input gated, and nothing in the session unlocks it (`native_plugin_failures.rs`).
//!
//! The tracker also keeps the plugin thread's longest turn of the last second ([`TurnFigures`]), because it already sees every
//! callback begin and end: a turn is one callback or `init`, filed when it ends in a quarter-second slot, and one still running
//! counts for as long as it has run. `crate::figures` turns that into what the IPC's `plugin_host` object publishes.
//!
//! The bookkeeping is [`BudgetTracker`] and [`Restarts`], pure over a [`Clock`], so the strike counting and the back-off are tested
//! with a clock the test moves; the watchdog thread only asks the tracker to sweep.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, Once, PoisonError};
use std::time::Duration;

use gnoblin_plugin_host::generation::PluginId;
use gnoblin_plugin_host::supervisor::{
    Clock, FaultAction, GenerationFault, Health, StrikePolicy, StrikeSupervisor, SystemClock,
};

use crate::log;

/// How long a callback may run before it counts as a strike.
pub const CALLBACK_BUDGET: Duration = Duration::from_secs(2);

/// How long a generation's `init` may run before it counts as a strike (and, in a reload, before the generation is refused): the
/// boot wait of `tree_attach`.
pub const INIT_BUDGET: Duration = Duration::from_secs(5);

/// The two limits. [`BudgetLimits::default`] is the design's; tests and drivers give shorter ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetLimits {
    /// A callback's limit.
    pub callback: Duration,
    /// A generation's `init` limit.
    pub init: Duration,
}

impl Default for BudgetLimits {
    fn default() -> Self {
        Self {
            callback: CALLBACK_BUDGET,
            init: INIT_BUDGET,
        }
    }
}

/// One callback or `init` that is running now.
struct WatchedCall {
    token: u64,
    plugin: PluginId,
    generation: u64,
    what: Arc<str>,
    since: Duration,
    limit: Duration,
    init: bool,
    struck: bool,
}

/// A callback or `init` that ran past its limit, as the sweep saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BudgetOverrun {
    /// The plugin it ran for.
    pub plugin: PluginId,
    /// The generation it ran in.
    pub generation: u64,
    /// What ran: `on_signal window.request`, `timer_add`, `init`.
    pub what: String,
    /// The limit it passed.
    pub limit: Duration,
    /// Whether it was the generation's `init`.
    pub init: bool,
    /// The plugin's strikes inside the window, this one included.
    pub strikes: usize,
    /// Whether this strike latched the plugin degraded.
    pub latched: bool,
    /// Whether the plugin was already degraded, and so this one was not counted.
    pub uncounted: bool,
}

impl fmt::Display for BudgetOverrun {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} of generation {} ran past its {:?} budget",
            self.what, self.generation, self.limit
        )
    }
}

/// How a callback that struck ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchEnded {
    /// How long it ran in all.
    pub ran: Duration,
    /// The plugin it ran for.
    pub plugin: PluginId,
    /// The generation it ran in.
    pub generation: u64,
    /// What it was.
    pub what: Arc<str>,
    /// Whether it had struck while it ran.
    pub struck: bool,
}

/// What `gnoblinctl plugin list` shows about one plugin's budget.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BudgetStatus {
    /// The limits in force.
    pub limits: BudgetLimits,
    /// Whether the plugin is degraded now: three strikes inside the window, and it has not started again since.
    pub degraded: bool,
    /// The plugin's strikes inside the window now.
    pub strikes: usize,
    /// The plugin's overruns since the plugin host started, counted or not.
    pub overruns: u64,
    /// The strikes of each of the plugin's generations that has had one, in generation order.
    pub by_generation: Vec<(u64, u64)>,
    /// The plugin's last overrun, in words.
    pub last: Option<String>,
    /// The plugin's callback running now that has run past its limit: what it is and for how long.
    pub stuck: Option<(String, Duration)>,
}

impl fmt::Display for BudgetStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "callback budget {:?}: {} strike(s) in the last 30 s, {} overrun(s) in all",
            self.limits.callback, self.strikes, self.overruns
        )?;
        if self.degraded {
            write!(
                f,
                "; DEGRADED: its generation is retired and it restarts after a back-off or at the next config.kdl save"
            )?;
        }
        if let Some((what, ran)) = &self.stuck {
            write!(f, "; {what} has run for {ran:.1?} and has not returned")?;
        }
        if let Some(last) = &self.last {
            write!(f, "; last: {last}")?;
        }
        Ok(())
    }
}

/// One plugin's account: its strikes and what it has overrun.
struct CallAccount<C: Clock> {
    supervisor: StrikeSupervisor<C>,
    overruns: u64,
    per_generation: HashMap<u64, u64>,
    last: Option<String>,
}

/// The longest turns of the last second, in four slots of a quarter second each: a turn is filed in the slot of the quarter
/// second it ended in, and the slots a second has passed over are forgotten. It holds no allocation and a turn costs one
/// comparison.
#[derive(Debug, Default)]
struct TurnWindow {
    slots: [TurnSlot; TURN_SLOTS],
}

/// The longest turn that ended in one quarter second.
#[derive(Clone, Copy, Debug, Default)]
struct TurnSlot {
    /// The quarter second plus one, so that a slot nothing was filed in (0) is told from the first one.
    quarter: u64,
    longest: Duration,
    plugin: PluginId,
}

/// How many quarter seconds make the window the figures look back over.
const TURN_SLOTS: usize = 4;

/// The width of one slot of the window, in milliseconds.
const TURN_SLOT_MS: u128 = 250;

impl TurnWindow {
    fn quarter(now: Duration) -> u64 {
        u64::try_from(now.as_millis() / TURN_SLOT_MS).unwrap_or(u64::MAX - 1) + 1
    }

    /// Files a turn of `plugin` that took `ran` and ended at `now`.
    fn record(&mut self, now: Duration, plugin: PluginId, ran: Duration) {
        let quarter = Self::quarter(now);
        let slot = &mut self.slots[(quarter % TURN_SLOTS as u64) as usize];
        if slot.quarter != quarter {
            *slot = TurnSlot {
                quarter,
                longest: ran,
                plugin,
            };
        } else if ran > slot.longest {
            slot.longest = ran;
            slot.plugin = plugin;
        }
    }

    /// The longest turn that ended in the last four quarter seconds (the last `0.75` to `1` second), and its plugin.
    fn longest(&self, now: Duration) -> Option<(Duration, PluginId)> {
        let quarter = Self::quarter(now);
        self.slots
            .iter()
            .filter(|slot| slot.quarter != 0 && slot.quarter + (TURN_SLOTS as u64) > quarter)
            .max_by_key(|slot| slot.longest)
            .map(|slot| (slot.longest, slot.plugin))
    }
}

/// What the plugin thread did in the last second: its longest turn and whose it was.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TurnFigures {
    /// The longest turn, in time.
    pub longest: Duration,
    /// The plugin that took it, `None` when no turn ran.
    pub plugin: Option<PluginId>,
    /// Whether any turn ended in the last second or one is running: while it is, the figures change with the clock.
    pub busy: bool,
}

/// The bookkeeping: what is running, each plugin's strikes, and the plugins that latched degraded and the host has not taken yet.
pub struct BudgetTracker<C: Clock> {
    clock: C,
    limits: BudgetLimits,
    policy: StrikePolicy,
    next_token: u64,
    running: Vec<WatchedCall>,
    accounts: HashMap<PluginId, CallAccount<C>>,
    init_overran: HashSet<u64>,
    latched: Vec<PluginId>,
    turns: TurnWindow,
    /// When the watchdog next looks, as it set it before it went to sleep: `None` while it sleeps with no time to wake at. A
    /// callback that starts before then, and whose limit ends after it, is looked at by that wake and needs none of its own.
    armed: Option<Duration>,
}

impl<C: Clock + Clone> BudgetTracker<C> {
    /// A tracker with nothing running and no strikes.
    pub fn new(clock: C, limits: BudgetLimits) -> Self {
        Self::with_policy(clock, limits, StrikePolicy::default())
    }

    /// [`BudgetTracker::new`] with a strike policy of its own.
    pub fn with_policy(clock: C, limits: BudgetLimits, policy: StrikePolicy) -> Self {
        Self {
            clock,
            limits,
            policy,
            next_token: 1,
            running: Vec::new(),
            accounts: HashMap::new(),
            init_overran: HashSet::new(),
            latched: Vec::new(),
            turns: TurnWindow::default(),
            armed: None,
        }
    }

    /// Replaces the limits. A callback already running keeps the one it started under.
    pub fn set_limits(&mut self, limits: BudgetLimits) {
        self.limits = limits;
    }

    fn account(&mut self, plugin: PluginId) -> &mut CallAccount<C> {
        let (policy, clock) = (self.policy, &self.clock);
        self.accounts.entry(plugin).or_insert_with(|| CallAccount {
            supervisor: StrikeSupervisor::new(policy, clock.clone()),
            overruns: 0,
            per_generation: HashMap::new(),
            last: None,
        })
    }

    /// Starts watching a callback of `plugin` (or, when `init`, a generation's `init`); the token ends the watch.
    pub fn enter(&mut self, plugin: PluginId, generation: u64, what: impl Into<Arc<str>>, init: bool) -> u64 {
        let token = self.next_token;
        self.next_token += 1;
        self.running.push(WatchedCall {
            token,
            plugin,
            generation,
            what: what.into(),
            since: self.clock.now(),
            limit: if init { self.limits.init } else { self.limits.callback },
            init,
            struck: false,
        });
        token
    }

    /// Whether the watchdog must be woken for a callback that starts now under `limit`: when it has no time to wake at, or its wake
    /// comes after the callback's limit. A run of short callbacks wakes it once, not once each.
    pub fn needs_wake(&self, init: bool) -> bool {
        let limit = if init { self.limits.init } else { self.limits.callback };
        self.armed.is_none_or(|armed| armed > self.clock.now() + limit)
    }

    /// The watchdog sleeps for at most `wait` (`None`: until woken) and will look when it ends.
    pub fn arm(&mut self, wait: Option<Duration>) {
        self.armed = wait.map(|wait| self.clock.now() + wait);
    }

    /// How long the watchdog stays awake to catch the callbacks that follow one: the shorter limit, which every callback that
    /// starts meanwhile outlasts.
    pub fn grace(&self) -> Duration {
        self.limits.callback.min(self.limits.init)
    }

    /// Stops watching. `None` for a token that is not running.
    pub fn leave(&mut self, token: u64) -> Option<WatchEnded> {
        let position = self.running.iter().position(|running| running.token == token)?;
        let running = self.running.swap_remove(position);
        let now = self.clock.now();
        let ran = now.saturating_sub(running.since);
        self.turns.record(now, running.plugin, ran);
        Some(WatchEnded {
            ran,
            plugin: running.plugin,
            generation: running.generation,
            what: running.what,
            struck: running.struck,
        })
    }

    /// Counts a strike against its plugin for every watched callback that has run past its limit and has not struck yet, and
    /// says what struck.
    pub fn sweep(&mut self) -> Vec<BudgetOverrun> {
        let now = self.clock.now();
        let mut struck = Vec::new();
        for running in &mut self.running {
            if !running.struck && now.saturating_sub(running.since) >= running.limit {
                running.struck = true;
                struck.push((
                    running.plugin,
                    running.generation,
                    running.what.to_string(),
                    running.limit,
                    running.init,
                ));
            }
        }
        struck
            .into_iter()
            .map(|(plugin, generation, what, limit, init)| {
                if init {
                    self.init_overran.insert(generation);
                }
                let account = self.account(plugin);
                account.overruns += 1;
                let degraded_before = matches!(account.supervisor.health(), Health::Degraded { .. });
                let action = account.supervisor.record_fault(GenerationFault::Budget);
                let degraded_now = matches!(account.supervisor.health(), Health::Degraded { .. });
                if !degraded_before {
                    *account.per_generation.entry(generation).or_default() += 1;
                }
                let overrun = BudgetOverrun {
                    plugin,
                    generation,
                    what,
                    limit,
                    init,
                    strikes: account.supervisor.strikes(),
                    latched: degraded_now && !degraded_before && action == FaultAction::GiveUp,
                    uncounted: degraded_before,
                };
                account.last = Some(overrun.to_string());
                if overrun.latched {
                    self.latched.push(plugin);
                }
                overrun
            })
            .collect()
    }

    /// How long until the next watched callback passes its limit, `None` when nothing is watched that has not struck.
    pub fn next_deadline(&self) -> Option<Duration> {
        let now = self.clock.now();
        self.running
            .iter()
            .filter(|running| !running.struck)
            .map(|running| (running.since + running.limit).saturating_sub(now))
            .min()
    }

    /// Whether `plugin` is degraded: it latched and has not started again since.
    pub fn degraded(&self, plugin: PluginId) -> bool {
        self.accounts
            .get(&plugin)
            .is_some_and(|account| matches!(account.supervisor.health(), Health::Degraded { .. }))
    }

    /// The plugins that latched degraded since the last call, each once, in the order they latched.
    pub fn take_degraded(&mut self) -> Vec<PluginId> {
        std::mem::take(&mut self.latched)
    }

    /// `plugin` starts again (after its back-off, a `config.kdl` save, an edit or a rebuild): its new generation has no strikes.
    pub fn restarted(&mut self, plugin: PluginId) {
        if let Some(account) = self.accounts.get_mut(&plugin) {
            account.supervisor.user_reload();
        }
        self.latched.retain(|latched| *latched != plugin);
    }

    /// Why `generation` may not take over a reload, `None` when it may: its `init` ran past the init limit.
    pub fn vet(&self, generation: u64) -> Option<String> {
        self.init_overran.contains(&generation).then(|| {
            format!(
                "had an init that held the plugin host thread past the {:?} init budget, so it does not replace the generation that was serving",
                self.limits.init
            )
        })
    }

    /// Forgets everything: for a new plugin host.
    pub fn reset(&mut self) {
        self.running.clear();
        self.accounts.clear();
        self.init_overran.clear();
        self.latched.clear();
        self.turns = TurnWindow::default();
    }

    /// The longest turn of the last second, a turn still running included at the length it has now.
    pub fn turn_figures(&self) -> TurnFigures {
        let now = self.clock.now();
        let mut figures = match self.turns.longest(now) {
            Some((longest, plugin)) => TurnFigures {
                longest,
                plugin: Some(plugin),
                busy: true,
            },
            None => TurnFigures::default(),
        };
        for running in &self.running {
            let ran = now.saturating_sub(running.since);
            figures.busy = true;
            if figures.plugin.is_none() || ran > figures.longest {
                figures.longest = ran;
                figures.plugin = Some(running.plugin);
            }
        }
        figures
    }

    /// `plugin`'s strikes inside the window now.
    pub fn strikes(&self, plugin: PluginId) -> usize {
        self.accounts
            .get(&plugin)
            .map_or(0, |account| account.supervisor.strikes())
    }

    /// What `plugin`'s status shows.
    pub fn status(&self, plugin: PluginId) -> BudgetStatus {
        let now = self.clock.now();
        let account = self.accounts.get(&plugin);
        let mut by_generation: Vec<(u64, u64)> = account
            .map(|account| account.per_generation.iter().map(|(g, n)| (*g, *n)).collect())
            .unwrap_or_default();
        by_generation.sort_unstable();
        BudgetStatus {
            limits: self.limits,
            degraded: self.degraded(plugin),
            strikes: account.map_or(0, |account| account.supervisor.strikes()),
            overruns: account.map_or(0, |account| account.overruns),
            by_generation,
            last: account.and_then(|account| account.last.clone()),
            stuck: self
                .running
                .iter()
                .filter(|running| running.struck && running.plugin == plugin)
                .map(|running| (running.what.to_string(), now.saturating_sub(running.since)))
                .max_by_key(|(_, ran)| *ran),
        }
    }
}

// ---- when a degraded plugin starts again -------------------------------------------------------------------------------

/// The back-off after the first degradation; each later one doubles it, up to [`BACKOFF_MAX`].
pub const BACKOFF_FIRST: Duration = Duration::from_secs(1);

/// The longest back-off.
pub const BACKOFF_MAX: Duration = Duration::from_secs(4);

/// The span in which the third degradation of a plugin gives up.
pub const GIVE_UP_WINDOW: Duration = Duration::from_secs(30);

/// The degradations inside [`GIVE_UP_WINDOW`] that give up.
pub const GIVE_UP_AFTER: usize = 3;

/// What becomes of a plugin that was just degraded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartVerdict {
    /// It loads again after this back-off, unless a `config.kdl` reload comes first.
    RestartIn(Duration),
    /// The third degradation within 30 s: it stays `failed` until its block is edited or its watched file changes.
    GiveUp,
}

/// One plugin's restarts.
#[derive(Default)]
struct RestartBackoff {
    /// When it degraded, inside the give-up window, oldest first.
    degradations: VecDeque<Duration>,
    /// How many back-offs it has had since the last `config.kdl` reload: the next one is `BACKOFF_FIRST << step`.
    step: u32,
    /// When its restart is due, on the clock.
    due: Option<Duration>,
}

/// When each degraded plugin loads again: a back-off of 1 s, then 2 s, then 4 s, or the next `config.kdl` reload, whichever
/// comes first; the third degradation within 30 s gives up. Pure over a [`Clock`]; the plugin host owns one.
pub struct Restarts<C: Clock> {
    clock: C,
    plugins: HashMap<PluginId, RestartBackoff>,
}

impl<C: Clock> Restarts<C> {
    /// No plugin degraded.
    pub fn new(clock: C) -> Self {
        Self {
            clock,
            plugins: HashMap::new(),
        }
    }

    /// `plugin` was degraded now: when it loads again, or that it gives up.
    pub fn degraded(&mut self, plugin: PluginId) -> RestartVerdict {
        let now = self.clock.now();
        let backoff = self.plugins.entry(plugin).or_default();
        while backoff
            .degradations
            .front()
            .is_some_and(|at| now.saturating_sub(*at) >= GIVE_UP_WINDOW)
        {
            backoff.degradations.pop_front();
        }
        backoff.degradations.push_back(now);
        if backoff.degradations.len() >= GIVE_UP_AFTER {
            backoff.due = None;
            return RestartVerdict::GiveUp;
        }
        let wait = BACKOFF_FIRST
            .checked_mul(1 << backoff.step.min(8))
            .map_or(BACKOFF_MAX, |wait| wait.min(BACKOFF_MAX));
        backoff.step += 1;
        backoff.due = Some(now + wait);
        RestartVerdict::RestartIn(wait)
    }

    /// How long until `plugin`'s restart, if one is due.
    pub fn until(&self, plugin: PluginId) -> Option<Duration> {
        let due = self.plugins.get(&plugin)?.due?;
        Some(due.saturating_sub(self.clock.now()))
    }

    /// How long until the first restart that is due, if any is: the longest the plugin host may sleep.
    pub fn next_due(&self) -> Option<Duration> {
        let now = self.clock.now();
        self.plugins
            .values()
            .filter_map(|backoff| backoff.due)
            .min()
            .map(|due| due.saturating_sub(now))
    }

    /// The plugins whose back-off has passed, in plugin order; each is taken once.
    pub fn due_now(&mut self) -> Vec<PluginId> {
        let now = self.clock.now();
        let mut due: Vec<PluginId> = self
            .plugins
            .iter_mut()
            .filter_map(|(plugin, backoff)| {
                backoff.due.is_some_and(|due| due <= now).then(|| {
                    backoff.due = None;
                    *plugin
                })
            })
            .collect();
        due.sort_unstable();
        due
    }

    /// `plugin` loaded again some other way (an edit of its block, a rebuild it watched) or was switched off: no restart is due.
    pub fn cancel(&mut self, plugin: PluginId) {
        if let Some(backoff) = self.plugins.get_mut(&plugin) {
            backoff.due = None;
        }
    }

    /// `config.kdl` was reloaded or saved: every degraded plugin but those in `waiting` loads again now, so no restart of theirs stays
    /// due, and their back-off starts from [`BACKOFF_FIRST`] again. A plugin in `waiting` (a crashed program whose block did not
    /// change) keeps its due restart and its back-off. The degradations stay counted for the give-up rule.
    pub fn config_reloaded(&mut self, waiting: &[PluginId]) {
        for (plugin, backoff) in &mut self.plugins {
            if !waiting.contains(plugin) {
                backoff.due = None;
                backoff.step = 0;
            }
        }
    }
}

// ---- the process's one tracker and its watchdog ----------------------------------------------------------------------

struct BudgetShared {
    tracker: Mutex<BudgetTracker<SystemClock>>,
    wake: Condvar,
}

static SHARED: LazyLock<BudgetShared> = LazyLock::new(|| BudgetShared {
    tracker: Mutex::new(BudgetTracker::new(SystemClock, BudgetLimits::default())),
    wake: Condvar::new(),
});

fn shared() -> &'static BudgetShared {
    &SHARED
}

fn tracker() -> MutexGuard<'static, BudgetTracker<SystemClock>> {
    shared().tracker.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts the watchdog on first use. It lives for the process: it sleeps until something is watched.
fn ensure_watchdog() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("gnoblin-budget".to_owned())
            .spawn(watchdog);
        if let Err(error) = spawned {
            log::error!("cannot start the callback budget watchdog: {error}; hung callbacks will not be counted");
        }
    });
}

fn watchdog() {
    let shared = shared();
    let mut tracker = shared.tracker.lock().unwrap_or_else(PoisonError::into_inner);
    // Whether the last sleep ended with nothing to watch: the watchdog then sleeps until a callback wakes it.
    let mut quiet = false;
    loop {
        let overruns = tracker.sweep();
        if !overruns.is_empty() {
            drop(tracker);
            for overrun in &overruns {
                report(overrun);
            }
            tracker = shared.tracker.lock().unwrap_or_else(PoisonError::into_inner);
            continue;
        }
        // A callback that starts while the watchdog is awake or asleep with a time set (`BudgetTracker::needs_wake`) wakes it
        // for nothing. A run of callbacks (a plugin's timers, its signals) therefore costs one wake, and the watchdog stays up
        // for the shortest limit after the last of them, then sleeps until the next run.
        let wait = match tracker.next_deadline() {
            // Round up so the sweep after the wait finds the callback past its limit, not a hair short of it.
            Some(wait) => Some(wait + Duration::from_millis(1)),
            None if !quiet => Some(tracker.grace()),
            None => None,
        };
        tracker.arm(wait);
        tracker = match wait {
            Some(wait) => {
                let (tracker, result) = shared
                    .wake
                    .wait_timeout(tracker, wait)
                    .unwrap_or_else(PoisonError::into_inner);
                quiet = result.timed_out() && tracker.next_deadline().is_none();
                tracker
            }
            None => {
                quiet = false;
                shared.wake.wait(tracker).unwrap_or_else(PoisonError::into_inner)
            }
        };
    }
}

/// The name a log line gives the plugin of `generation`: its name in `config.kdl`, or its number when the generation has none.
fn plugin_name(generation: u64, plugin: PluginId) -> String {
    crate::registry::HOST
        .info(generation)
        .map(|info| info.plugin_name.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| format!("#{plugin}"))
}

/// The log lines of one strike. Logged once per callback: the sweep marks it. The line's `plugin` field names the plugin, so
/// `gnoblinctl log --plugin NAME` finds it.
fn report(overrun: &BudgetOverrun) {
    let what = if overrun.init { "init" } else { "callback" };
    let name = plugin_name(overrun.generation, overrun.plugin);
    if overrun.uncounted {
        log::error!(
            plugin = name.as_str(),
            generation = overrun.generation,
            "the plugin {name}: the {what} {overrun}; the plugin is degraded already, so this is not counted again"
        );
    } else if overrun.latched {
        // The host loop retires the generation once the callback returns; a poke says it has something to look at.
        crate::wake::poke();
        log::error!(
            plugin = name.as_str(),
            generation = overrun.generation,
            "the plugin {name}: the {what} {overrun}; strike {} within 30 s, so the plugin is DEGRADED: its generation \
             retires once the callback returns, and it restarts after a back-off or at the next config.kdl save; the other \
             plugins run on",
            overrun.strikes
        );
    } else {
        log::error!(
            plugin = name.as_str(),
            generation = overrun.generation,
            "the plugin {name}: the {what} {overrun}; strike {} within 30 s (three degrade the plugin); a native callback \
             cannot be interrupted, so the plugin host thread stays held until it returns",
            overrun.strikes
        );
    }
}

/// Watches one callback or `init` until it is dropped.
#[must_use = "the watch ends when the guard is dropped"]
pub(crate) struct BudgetWatch(Option<u64>);

impl Drop for BudgetWatch {
    fn drop(&mut self) {
        let Some(token) = self.0.take() else { return };
        let finished = tracker().leave(token);
        crate::figures::turn_changed();
        if let Some(finished) = finished.filter(|finished| finished.struck) {
            let name = plugin_name(finished.generation, finished.plugin);
            log::warn!(
                plugin = name.as_str(),
                generation = finished.generation,
                "the plugin {name}: {} of generation {} returned after {:.1?}",
                finished.what,
                finished.generation,
                finished.ran
            );
        }
    }
}

fn enter(generation: u64, what: &Arc<str>, init: bool) -> BudgetWatch {
    ensure_watchdog();
    // Read before the tracker's lock: the generation table has a lock of its own.
    let plugin = crate::registry::plugin_of(generation).unwrap_or(0);
    let (token, wake) = {
        let mut tracker = tracker();
        let wake = tracker.needs_wake(init);
        (tracker.enter(plugin, generation, Arc::clone(what), init), wake)
    };
    if wake {
        shared().wake.notify_one();
    }
    crate::figures::turn_changed();
    BudgetWatch(Some(token))
}

/// Watches a callback of `generation` called `what` (`timer_add`, `on_signal window.request`).
pub(crate) fn watch(generation: u64, what: &Arc<str>) -> BudgetWatch {
    enter(generation, what, false)
}

/// The `init`s running now, by generation: the loader tells the lifecycle observer when each begins and ends.
static INITS: LazyLock<Mutex<HashMap<u64, BudgetWatch>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// The `init` of `generation` begins: it is watched against the init limit until [`init_ended`].
pub(crate) fn init_begun(generation: u64) {
    let guard = enter(generation, &Arc::from("init"), true);
    INITS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(generation, guard);
}

/// The `init` of `generation` returned, failed or panicked.
pub(crate) fn init_ended(generation: u64) {
    // The guard is dropped outside the table's lock: it takes the tracker's.
    let guard = INITS.lock().unwrap_or_else(PoisonError::into_inner).remove(&generation);
    drop(guard);
}

/// The budget status of `plugin`.
pub fn status(plugin: PluginId) -> BudgetStatus {
    tracker().status(plugin)
}

/// The plugin thread's longest turn of the last second.
pub fn turn_figures() -> TurnFigures {
    tracker().turn_figures()
}

/// `plugin`'s strikes inside the window now.
pub fn strikes(plugin: PluginId) -> usize {
    tracker().strikes(plugin)
}

/// Whether `plugin` is degraded.
pub fn degraded(plugin: PluginId) -> bool {
    tracker().degraded(plugin)
}

/// The plugins that latched degraded since the last call: the plugin host retires each of them.
pub fn take_degraded() -> Vec<PluginId> {
    tracker().take_degraded()
}

/// `plugin` starts again: its new generation has no strikes.
pub fn restarted(plugin: PluginId) {
    tracker().restarted(plugin);
}

/// Why `generation` may not take over a reload, `None` when it may.
pub(crate) fn vet(generation: u64) -> Option<String> {
    tracker().vet(generation)
}

/// Replaces the limits. For the tests and the scenario driver: the design's limits are the defaults and the only ones a session has.
pub fn set_limits(limits: BudgetLimits) {
    tracker().set_limits(limits);
    // A watch already in a long wait must look again at the shorter limit.
    shared().wake.notify_one();
}

/// Forgets every strike and watch: a new plugin host starts clean.
pub fn reset() {
    tracker().reset();
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gnoblin_plugin_host::supervisor::ManualClock;

    use super::{BudgetLimits, BudgetTracker, RestartVerdict, Restarts, TurnFigures};

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn tracker() -> (BudgetTracker<ManualClock>, ManualClock) {
        let clock = ManualClock::default();
        // The manual clock reads zero until it is moved; start it a minute in so no strike is "older than the window" by accident.
        clock.advance(secs(60));
        (BudgetTracker::new(clock.clone(), BudgetLimits::default()), clock)
    }

    /// One callback of `plugin` in `generation` that runs `ran` and returns.
    fn overrun(
        tracker: &mut BudgetTracker<ManualClock>,
        clock: &ManualClock,
        plugin: u64,
        generation: u64,
        ran: Duration,
    ) {
        let token = tracker.enter(plugin, generation, "timer_add", false);
        clock.advance(ran);
        tracker.sweep();
        tracker.leave(token);
    }

    fn millis(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn the_longest_turn_of_the_last_second_is_told_with_the_plugin_that_took_it() {
        let (mut tracker, clock) = tracker();
        assert_eq!(tracker.turn_figures(), TurnFigures::default(), "nothing ran");
        let short = tracker.enter(1, 10, "timer_add", false);
        clock.advance(millis(30));
        tracker.leave(short);
        let long = tracker.enter(2, 20, "on_signal window.request", false);
        clock.advance(millis(120));
        tracker.leave(long);
        let figures = tracker.turn_figures();
        assert_eq!((figures.longest, figures.plugin), (millis(120), Some(2)));
        assert!(figures.busy);

        // The turns age out together once a second has passed over them.
        clock.advance(millis(1100));
        assert_eq!(tracker.turn_figures(), TurnFigures::default());
    }

    #[test]
    fn a_turn_that_has_not_returned_counts_for_as_long_as_it_has_run() {
        let (mut tracker, clock) = tracker();
        let finished = tracker.enter(1, 10, "timer_add", false);
        clock.advance(millis(40));
        tracker.leave(finished);
        let held = tracker.enter(2, 20, "on_signal", false);
        clock.advance(millis(500));
        let figures = tracker.turn_figures();
        assert_eq!((figures.longest, figures.plugin), (millis(500), Some(2)));
        clock.advance(secs(3));
        let figures = tracker.turn_figures();
        assert_eq!(
            (figures.longest, figures.plugin),
            (millis(3500), Some(2)),
            "still held, still counted"
        );
        tracker.leave(held);
        clock.advance(millis(1100));
        assert_eq!(
            tracker.turn_figures(),
            TurnFigures::default(),
            "gone once it returned and a second passed"
        );
    }

    #[test]
    fn a_turn_inside_its_slot_keeps_the_longest_of_the_quarter_second() {
        let (mut tracker, clock) = tracker();
        for (plugin, ran) in [(1, 10), (2, 80), (3, 20)] {
            let turn = tracker.enter(plugin, plugin * 10, "timer_add", false);
            clock.advance(millis(ran));
            tracker.leave(turn);
        }
        let figures = tracker.turn_figures();
        assert_eq!((figures.longest, figures.plugin), (millis(80), Some(2)));
    }

    #[test]
    fn each_plugins_strikes_are_its_own_and_leave_with_the_window() {
        let (mut tracker, clock) = tracker();
        let held = tracker.enter(1, 10, "timer_add", false);
        clock.advance(secs(3));
        assert_eq!(tracker.sweep().len(), 1);
        tracker.leave(held);
        assert_eq!((tracker.strikes(1), tracker.strikes(2)), (1, 0));
        clock.advance(secs(31));
        assert_eq!(tracker.strikes(1), 0, "a strike leaves with the 30 s window");
    }

    /// The watchdog slept through a run of short callbacks, one wake each, which at a plugin's thirty callbacks a second was a
    /// wake of its own thread seven times a second in an idle session.
    #[test]
    fn a_callback_that_starts_before_the_watchdogs_next_look_needs_no_wake_of_its_own() {
        let (mut tracker, clock) = tracker();
        // Asleep with no time to wake at: the first callback of a run wakes it.
        assert!(tracker.needs_wake(false));
        // Awake for the shortest limit after it: the callbacks that follow are looked at by that wake.
        tracker.arm(Some(tracker.grace()));
        clock.advance(Duration::from_millis(500));
        assert!(
            !tracker.needs_wake(false),
            "the look comes before this callback's limit ends"
        );
        assert!(!tracker.needs_wake(true), "and before an init's");
        // The look has passed with nothing to watch, and the watchdog sleeps for good.
        tracker.arm(None);
        assert!(tracker.needs_wake(false));
        // A look set for after the limit of a callback is too late for it.
        tracker.arm(Some(secs(30)));
        assert!(tracker.needs_wake(false));
    }

    #[test]
    fn a_callback_inside_its_budget_is_not_a_strike() {
        let (mut tracker, clock) = tracker();
        let token = tracker.enter(1, 1, "timer_add", false);
        clock.advance(Duration::from_millis(1999));
        assert!(tracker.sweep().is_empty());
        let finished = tracker.leave(token).expect("it was running");
        assert!(!finished.struck);
        assert_eq!(finished.ran, Duration::from_millis(1999));
        assert_eq!(tracker.status(1).overruns, 0);
    }

    #[test]
    fn a_callback_past_the_budget_strikes_once_while_it_is_still_running() {
        let (mut tracker, clock) = tracker();
        let token = tracker.enter(3, 7, "on_signal window.request", false);
        assert_eq!(tracker.next_deadline(), Some(secs(2)));
        clock.advance(secs(2));
        let overruns = tracker.sweep();
        assert_eq!(overruns.len(), 1, "{overruns:?}");
        assert_eq!(overruns[0].plugin, 3);
        assert_eq!(overruns[0].generation, 7);
        assert_eq!(overruns[0].what, "on_signal window.request");
        assert_eq!(overruns[0].strikes, 1);
        assert!(!overruns[0].latched);
        // Logged once: the sweep does not strike the same callback again, however long it runs.
        clock.advance(secs(20));
        assert!(tracker.sweep().is_empty());
        assert_eq!(
            tracker.next_deadline(),
            None,
            "a callback that struck is not waited for again"
        );
        let status = tracker.status(3);
        assert_eq!(status.strikes, 1);
        assert_eq!(status.stuck.as_ref().map(|stuck| stuck.1), Some(secs(22)));
        assert!(tracker.status(4).stuck.is_none(), "another plugin is not stuck");
        let finished = tracker.leave(token).expect("running");
        assert!(finished.struck);
        assert_eq!(finished.plugin, 3);
        assert_eq!(finished.ran, secs(22));
        assert!(tracker.status(3).stuck.is_none());
    }

    #[test]
    fn three_strikes_in_thirty_seconds_degrade_the_plugin_once_and_a_restart_clears_its_strikes() {
        let (mut tracker, clock) = tracker();
        for strike in 1..=3 {
            let token = tracker.enter(2, 4, "timer_add", false);
            clock.advance(secs(3));
            let overruns = tracker.sweep();
            assert_eq!(overruns.len(), 1);
            assert_eq!(overruns[0].strikes, strike);
            assert_eq!(overruns[0].latched, strike == 3, "strike {strike}");
            tracker.leave(token);
            clock.advance(secs(1));
        }
        assert!(tracker.degraded(2));
        assert_eq!(tracker.status(2).by_generation, [(4, 3)]);
        // The host takes the plugin once.
        assert_eq!(tracker.take_degraded(), [2]);
        assert!(tracker.take_degraded().is_empty());
        // A fourth overrun while degraded (a callback that was already running) is seen but not counted, and latches nothing.
        let token = tracker.enter(2, 4, "timer_add", false);
        clock.advance(secs(3));
        let overruns = tracker.sweep();
        assert!(overruns[0].uncounted && !overruns[0].latched, "{overruns:?}");
        tracker.leave(token);
        assert!(tracker.take_degraded().is_empty());
        assert_eq!(tracker.status(2).by_generation, [(4, 3)]);
        assert_eq!(tracker.status(2).overruns, 4);

        tracker.restarted(2);
        assert!(!tracker.degraded(2));
        assert_eq!(tracker.status(2).strikes, 0);
        assert_eq!(tracker.status(2).overruns, 4, "what it overran stays in its account");
    }

    #[test]
    fn strikes_are_counted_per_plugin_so_one_plugins_overruns_never_degrade_another() {
        let (mut tracker, clock) = tracker();
        // Two plugins, two strikes each, interleaved inside one 30 s window: four overruns, and neither plugin has three.
        for _ in 0..2 {
            overrun(&mut tracker, &clock, 1, 10, secs(3));
            overrun(&mut tracker, &clock, 2, 20, secs(3));
        }
        assert!(!tracker.degraded(1) && !tracker.degraded(2));
        assert!(tracker.take_degraded().is_empty());
        assert_eq!((tracker.status(1).strikes, tracker.status(2).strikes), (2, 2));
        // A third for plugin 2 degrades plugin 2 alone.
        overrun(&mut tracker, &clock, 2, 20, secs(3));
        assert!(tracker.degraded(2));
        assert!(!tracker.degraded(1));
        assert_eq!(tracker.take_degraded(), [2]);
        assert_eq!(tracker.status(1).strikes, 2);
        assert!(!tracker.status(1).to_string().contains("DEGRADED"));
        assert!(
            tracker
                .status(2)
                .last
                .as_deref()
                .is_some_and(|last| last.contains("generation 20"))
        );
        assert!(
            tracker
                .status(1)
                .last
                .as_deref()
                .is_some_and(|last| last.contains("generation 10"))
        );
    }

    #[test]
    fn strikes_older_than_the_window_do_not_latch() {
        let (mut tracker, clock) = tracker();
        for _ in 0..2 {
            overrun(&mut tracker, &clock, 1, 1, secs(3));
        }
        clock.advance(secs(30));
        let token = tracker.enter(1, 1, "timer_add", false);
        clock.advance(secs(3));
        let overruns = tracker.sweep();
        tracker.leave(token);
        assert_eq!(overruns[0].strikes, 1, "the first two aged out");
        assert!(!tracker.degraded(1));
    }

    #[test]
    fn an_init_has_its_own_limit_and_a_generation_whose_init_overran_may_not_take_over() {
        let (mut tracker, clock) = tracker();
        let token = tracker.enter(1, 9, "init", true);
        clock.advance(secs(4));
        assert!(tracker.sweep().is_empty(), "an init may use five seconds");
        clock.advance(secs(1));
        let overruns = tracker.sweep();
        assert_eq!(overruns.len(), 1);
        assert!(overruns[0].init);
        tracker.leave(token);
        let why = tracker.vet(9).expect("it overran");
        assert!(why.contains("init budget"), "{why}");
        assert_eq!(tracker.vet(10), None);
    }

    #[test]
    fn a_reset_forgets_every_plugin() {
        let (mut tracker, clock) = tracker();
        let token = tracker.enter(1, 1, "init", true);
        clock.advance(secs(6));
        tracker.sweep();
        tracker.leave(token);
        tracker.reset();
        assert_eq!(tracker.vet(1), None);
        let status = tracker.status(1);
        assert_eq!((status.overruns, status.strikes, status.last), (0, 0, None));
    }

    #[test]
    fn the_status_says_what_a_person_needs() {
        let (mut tracker, clock) = tracker();
        for _ in 0..3 {
            overrun(&mut tracker, &clock, 5, 2, secs(3));
        }
        let text = tracker.status(5).to_string();
        assert!(text.contains("3 strike(s)"), "{text}");
        assert!(text.contains("DEGRADED"), "{text}");
        assert!(text.contains("restarts after a back-off"), "{text}");
        assert!(text.contains("timer_add of generation 2"), "{text}");
    }

    #[test]
    fn a_degraded_plugin_restarts_after_one_then_two_seconds_and_the_third_degradation_in_thirty_seconds_gives_up() {
        let clock = ManualClock::default();
        clock.advance(secs(60));
        let mut restarts = Restarts::new(clock.clone());
        assert_eq!(restarts.degraded(7), RestartVerdict::RestartIn(secs(1)));
        assert_eq!(restarts.until(7), Some(secs(1)));
        clock.advance(Duration::from_millis(999));
        assert!(restarts.due_now().is_empty(), "not before its back-off");
        clock.advance(Duration::from_millis(1));
        assert_eq!(restarts.due_now(), [7]);
        assert!(restarts.due_now().is_empty(), "taken once");
        assert_eq!(restarts.until(7), None);

        clock.advance(secs(5));
        assert_eq!(restarts.degraded(7), RestartVerdict::RestartIn(secs(2)));
        clock.advance(secs(2));
        assert_eq!(restarts.due_now(), [7]);

        clock.advance(secs(5));
        assert_eq!(
            restarts.degraded(7),
            RestartVerdict::GiveUp,
            "the third degradation within 30 s"
        );
        assert_eq!(restarts.until(7), None);
        clock.advance(secs(10));
        assert!(restarts.due_now().is_empty());
    }

    #[test]
    fn the_back_off_doubles_up_to_four_seconds_while_degradations_are_spread_out() {
        let clock = ManualClock::default();
        let mut restarts = Restarts::new(clock.clone());
        for wait in [1, 2, 4, 4] {
            assert_eq!(restarts.degraded(3), RestartVerdict::RestartIn(secs(wait)));
            clock.advance(secs(wait));
            assert_eq!(restarts.due_now(), [3]);
            // Out of the give-up window before the next one.
            clock.advance(secs(31));
        }
    }

    #[test]
    fn a_config_reload_comes_first_clears_the_back_off_and_keeps_the_give_up_count() {
        let clock = ManualClock::default();
        let mut restarts = Restarts::new(clock.clone());
        assert_eq!(restarts.degraded(1), RestartVerdict::RestartIn(secs(1)));
        assert_eq!(restarts.degraded(2), RestartVerdict::RestartIn(secs(1)));
        // A save of config.kdl: both load now, and no restart stays due.
        restarts.config_reloaded(&[]);
        assert_eq!(restarts.until(1), None);
        clock.advance(secs(10));
        assert!(restarts.due_now().is_empty());
        // The back-off starts at one second again.
        assert_eq!(restarts.degraded(1), RestartVerdict::RestartIn(secs(1)));
        // But the degradations still count: plugin 1 has had two in 30 s, so its third gives up.
        restarts.cancel(1);
        assert_eq!(restarts.degraded(1), RestartVerdict::GiveUp);
        // Plugin 2 has its own count.
        assert_eq!(restarts.degraded(2), RestartVerdict::RestartIn(secs(1)));
    }

    #[test]
    fn a_config_reload_leaves_a_waiting_plugin_its_due_restart_and_its_back_off() {
        let clock = ManualClock::default();
        let mut restarts = Restarts::new(clock.clone());
        assert_eq!(restarts.degraded(1), RestartVerdict::RestartIn(secs(1)));
        assert_eq!(restarts.degraded(2), RestartVerdict::RestartIn(secs(1)));
        // Plugin 1 waits (a crashed program whose block did not change); plugin 2 loads now.
        restarts.config_reloaded(&[1]);
        assert_eq!(restarts.until(1), Some(secs(1)));
        assert_eq!(restarts.until(2), None);
        clock.advance(secs(1));
        assert_eq!(restarts.due_now(), [1]);
        // Its back-off went on: the next wait is two seconds.
        assert_eq!(restarts.degraded(1), RestartVerdict::RestartIn(secs(2)));
    }
}
