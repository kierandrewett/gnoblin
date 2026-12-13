//! Plugin hooks: plugin code the compositor thread runs synchronously.
//!
//! A plugin may register a hook that the compositor calls in its input, pick or frame path, as Wayfire's plugins do: an **input
//! filter** sees every keyboard, pointer, touch, touchpad gesture and tablet event, every scroll frame of a virtual pointer and every
//! device that joins or leaves the seat before it is routed, and may rewrite it, drop it or inject others; a
//! **hit test** answers what takes the pointer at a point; a **frame hook** runs before each frame of an output is composed and after
//! it is presented, and before the compose may set a node's `mesh` for that frame through a [`FrameWriter`]. A plugin may also serve a **Wayland protocol** of its own ([`crate::plugin_protocols`]). These are the only places
//! plugin code runs on the compositor thread; every other plugin callback runs on the plugin host thread.
//!
//! Nothing can stop a hook that hangs or crashes: it hangs or crashes the compositor. Each call is timed, and one longer than its
//! budget ([`INPUT_BUDGET`], [`HIT_TEST_BUDGET`], [`FRAME_BUDGET`], [`PROTOCOL_BUDGET`]) is logged with the plugin's name, at most
//! once a second per hook, with the number of overruns since the last line.
//!
//! # Registration and removal
//!
//! [`PluginHooks`] is the process's table. The core library registers into it from the plugin host thread, as the plugin asks, and
//! the compositor thread reads it. A hook of a staged generation is not called until [`PluginHooks::activate`] says its generation
//! took over, so two generations of one plugin never both filter an event. [`PluginHooks::remove`] takes a hook out and then waits for
//! a call of it that is running on the compositor thread to return: after it returns nothing of the hook runs again, so the caller may
//! free what the hook used. A hook runs no table function that waits for the plugin thread, so the wait always ends when the hook does.
//!
//! The compositor thread reads each list as one shared snapshot (an `Arc` clone, no allocation per event); a registration replaces the
//! snapshot.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use gnoblin_backend::InputEvent;
pub use gnoblin_backend::render::compose::FrameWriter;
/// Why a [`FrameWriter`] refused a write: the code a transaction's refusal has.
pub use gnoblin_render::transaction::Code as FrameRefusal;
use gnoblin_types::OutputId;
pub use gnoblin_wayland_protocols::zwlr_virtual_pointer_v1::{ScrollAxis, ScrollFrame};
pub use smithay::backend::input::AxisSource;

use crate::log;

/// How long one call of an input filter may take before it is logged.
pub const INPUT_BUDGET: Duration = Duration::from_millis(1);
/// How long one call of a hit test may take before it is logged.
pub const HIT_TEST_BUDGET: Duration = Duration::from_millis(1);
/// How long one call of a frame hook may take before it is logged.
pub const FRAME_BUDGET: Duration = Duration::from_millis(2);
/// How long one call of a protocol's handler may take before it is logged.
pub const PROTOCOL_BUDGET: Duration = Duration::from_millis(2);

/// How often one hook's overruns are logged at most.
const OVERRUN_LOG_EVERY: Duration = Duration::from_secs(1);

/// Now, in nanoseconds of `CLOCK_MONOTONIC`: the clock the hooks' times are on, and the one `wp_presentation` states.
#[must_use]
pub fn monotonic_ns() -> u64 {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    u64::try_from(now.tv_sec).unwrap_or(0) * 1_000_000_000 + u64::try_from(now.tv_nsec).unwrap_or(0)
}

/// Now, in microseconds of `CLOCK_MONOTONIC`.
#[must_use]
pub fn monotonic_us() -> u64 {
    monotonic_ns() / 1000
}
/// Who registered a hook: a generation of a plugin, where the plugin stands in load order, and whether the generation serves now.
#[derive(Clone, Debug)]
pub struct HookOwner {
    /// The generation that registered the hook. Its retirement removes the hook.
    pub generation: u64,
    /// The plugin's name, as `config.kdl` names it: what an overrun's log line says.
    pub plugin: String,
    /// The plugin's place in load order; a smaller rank comes first among hooks of one priority.
    pub rank: usize,
    /// Whether the generation serves now. A staged generation's hooks wait for [`PluginHooks::activate`].
    pub active: bool,
}

/// What an input filter decided about the event it was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The event, as the filter left it, goes on to the next filter and then to the routing.
    Pass,
    /// The event is dropped: no later filter sees it and nothing is routed.
    Drop,
}

/// One event an input filter sees: an event of a device or of a virtual input client, or a scroll frame of a virtual pointer (which
/// states a source and a stop, so it is not one of the backend's [`InputEvent::PointerAxis`]).
#[derive(Clone, Debug, PartialEq)]
pub enum HookedInput {
    /// An event as a device or a virtual keyboard or pointer produced it.
    Event(InputEvent),
    /// A scroll frame of a virtual pointer (`zwlr_virtual_pointer_v1`).
    Scroll(ScrollFrame),
}

/// What the compositor tells an input filter beside the event: when it took the event, what each key is in the seat's keymap, and
/// whether a key goes to a window that inhibits the session's shortcuts.
#[derive(Clone, Copy, Debug, Default)]
pub struct FilterContext<'a> {
    /// When the compositor took the event, in microseconds of the monotonic clock.
    pub time_us: u64,
    /// The keysym of each key code (evdev), indexed by the code: the key's symbol on the first level of the seat's active layout.
    pub keysyms: &'a [u32],
    /// For a key: the surface with the keyboard focus holds an active shortcuts inhibitor, so the session's shortcuts are off and
    /// the key goes to it. False for every other event.
    pub shortcuts_inhibited: bool,
}

impl FilterContext<'_> {
    /// The keysym of the key `code` (evdev) on the first level of the seat's active layout: what the keymap makes the key with no
    /// modifier held. Zero (`NoSymbol`) for a code the keymap has no symbol for.
    #[must_use]
    pub fn keysym(&self, code: u32) -> u32 {
        usize::try_from(code)
            .ok()
            .and_then(|code| self.keysyms.get(code))
            .copied()
            .unwrap_or(0)
    }
}

/// An input filter: sees each event before it is routed. `event` may be changed in place; events pushed to `inject` are routed right
/// after it, whatever the verdict, and meet no filter. `context` says when the compositor took the event, what each key is in the
/// seat's keymap and whether the focused window inhibits the session's shortcuts. A device joining or leaving ([`InputEvent::DeviceAdded`], [`InputEvent::DeviceRemoved`]) is routed whatever the
/// filter answers, and unchanged: the seat must know its devices.
pub trait InputFilter: Send + Sync {
    /// Filters one event.
    fn filter(&self, event: &mut HookedInput, context: &FilterContext<'_>, inject: &mut Vec<HookedInput>) -> Verdict;
}

/// A hit test's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    /// No answer: the next hook, then the compositor's own pick, decides.
    Default,
    /// The tree node with this id (a window node or a node of the tree's holder) takes the pointer.
    Node(u64),
    /// Nothing takes the pointer at the point.
    Nothing,
}

/// A hit test: what takes the pointer at a point of the layout, in logical pixels.
pub trait HitTester: Send + Sync {
    /// Answers for one point.
    fn hit(&self, x: f64, y: f64) -> Hit;
}

/// When a frame hook runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FramePhase {
    /// Before the compositor composes a frame of the output.
    BeforeCompose,
    /// After a frame of the output was presented.
    Presented,
}

/// One frame of one output, as a frame hook is told. With [`FramePhase::Presented`] the timing is this frame's; with
/// [`FramePhase::BeforeCompose`] it is the last presented frame's (zero before the first) and `time_ns` is now.
#[derive(Clone, Copy, Debug)]
pub struct FrameInfo<'a> {
    /// When the hook runs.
    pub phase: FramePhase,
    /// The output.
    pub output: OutputId,
    /// The output's connector name.
    pub name: &'a str,
    /// Frames presented on the output since it appeared, from 1.
    pub sequence: u64,
    /// Monotonic nanoseconds: now, or when the frame reached the screen.
    pub time_ns: u64,
    /// The refresh period in nanoseconds, zero when unknown.
    pub refresh_ns: u64,
    /// Nanoseconds since the presentation before, zero for the first.
    pub interval_ns: u64,
    /// Nanoseconds `Backend::render` took for the frame ([`crate::FrameTiming::draw`]).
    pub draw_ns: u64,
    /// Whether the frame missed a refresh: it came more than one and a half refresh periods after the one before
    /// although its draw began within one refresh period of that one's presentation
    /// ([`crate::FrameTiming::missed`]).
    pub missed: bool,
}

/// A frame hook. Its answer before a compose is whether the output should draw its next frame even when nothing on it changed; the
/// answer after a presentation is ignored. Before a compose it is given the frame's [`FrameWriter`], to read where nodes are and set
/// their `mesh` for the frame (`gnoblin-backend`'s `frame_values`); after a presentation it is given none.
pub trait FrameHook: Send + Sync {
    /// Runs for one frame.
    fn frame(&self, frame: &FrameInfo<'_>, writer: Option<&mut FrameWriter<'_>>) -> bool;
}

/// Locks `mutex`, taking the data of a poisoned one: a hook's panic is caught at the ABI boundary, so poison can only come from a
/// bug in this module, and the table must keep serving.
pub(crate) fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The part every registration shares: its owner, its order, and the timing of its calls.
pub(crate) struct Entry<T: ?Sized> {
    pub(crate) id: u64,
    pub(crate) generation: u64,
    pub(crate) plugin: Arc<str>,
    pub(crate) rank: usize,
    pub(crate) priority: i32,
    pub(crate) active: AtomicBool,
    /// The hook, or `None` once removed. A call holds the lock, so a removal waits for it.
    pub(crate) hook: Mutex<Option<Box<T>>>,
    /// Overruns not yet logged, and when the last line was written (milliseconds since `epoch`, plus one; zero for never).
    overruns: AtomicU64,
    logged_at: AtomicU64,
    epoch: Instant,
    what: &'static str,
    budget: Duration,
}

impl<T: ?Sized> Entry<T> {
    pub(crate) fn new(
        id: u64,
        owner: &HookOwner,
        priority: i32,
        hook: Box<T>,
        what: &'static str,
        budget: Duration,
    ) -> Self {
        Self {
            id,
            generation: owner.generation,
            plugin: Arc::from(owner.plugin.as_str()),
            rank: owner.rank,
            priority,
            active: AtomicBool::new(owner.active),
            hook: Mutex::new(Some(hook)),
            overruns: AtomicU64::new(0),
            logged_at: AtomicU64::new(0),
            epoch: Instant::now(),
            what,
            budget,
        }
    }

    /// Runs `call` with the hook, timed, unless the hook was removed or its generation does not serve yet. `None` when it did not run.
    pub(crate) fn call<R>(&self, call: impl FnOnce(&T) -> R) -> Option<R> {
        if !self.active.load(Ordering::Acquire) {
            return None;
        }
        let guard = lock(&self.hook);
        let hook = guard.as_deref()?;
        let started = Instant::now();
        let answer = call(hook);
        let took = started.elapsed();
        drop(guard);
        if took > self.budget {
            self.overran(took);
        }
        Some(answer)
    }

    /// Counts an overrun and logs it, at most once a second.
    fn overran(&self, took: Duration) {
        let pending = self.overruns.fetch_add(1, Ordering::Relaxed) + 1;
        let now = u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX - 1) + 1;
        let last = self.logged_at.load(Ordering::Relaxed);
        let every = u64::try_from(OVERRUN_LOG_EVERY.as_millis()).unwrap_or(u64::MAX);
        if last != 0 && now.saturating_sub(last) < every {
            return;
        }
        if self
            .logged_at
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        self.overruns.fetch_sub(pending, Ordering::Relaxed);
        let plugin = &*self.plugin;
        let what = self.what;
        log::warn!(
            area = "hooks",
            plugin,
            hook = what,
            took_us = u64::try_from(took.as_micros()).unwrap_or(u64::MAX),
            budget_us = u64::try_from(self.budget.as_micros()).unwrap_or(u64::MAX),
            overruns = pending,
            "the {what} hook of the plugin {plugin} took {took:?}, over its budget of {:?} ({pending} overrun(s) since the last \
             report); the compositor waited for it",
            self.budget
        );
    }

    /// Takes the hook out, waiting for a call of it that is running.
    fn take(&self) {
        let taken = lock(&self.hook).take();
        drop(taken);
    }

    /// The order hooks of one list run in: priority, then load order, then registration order.
    fn order(&self) -> (i32, usize, u64) {
        (self.priority, self.rank, self.id)
    }
}

/// A frame hook and the output it is for.
pub(crate) struct FrameEntry {
    pub(crate) output: Option<String>,
    pub(crate) entry: Entry<dyn FrameHook>,
}

/// One shared snapshot of a list.
type List<T> = Arc<Vec<Arc<T>>>;

#[derive(Default)]
struct Lists {
    input: List<Entry<dyn InputFilter>>,
    hit: List<Entry<dyn HitTester>>,
    frame: List<FrameEntry>,
}

/// What [`PluginHooks::filter_input`] made of one event.
#[derive(Debug, Default)]
pub struct Filtered {
    /// The event to route, or `None` when a filter dropped it.
    pub event: Option<HookedInput>,
    /// The events the filters injected, to route after it, in the order they were pushed.
    pub injected: Vec<HookedInput>,
}

#[derive(Default)]
struct Shared {
    lists: Mutex<Lists>,
    next_id: AtomicU64,
    /// Wakes the compositor's loop for work a registration or a send left it (a global to advertise, an event to send).
    waker: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    protocols: crate::plugin_protocols::Protocols,
}

/// The plugin hooks of the process: registered into from the plugin host thread, called on the compositor thread. Every clone
/// shares one table.
#[derive(Clone, Default)]
pub struct PluginHooks {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for PluginHooks {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let lists = lock(&self.shared.lists);
        formatter
            .debug_struct("PluginHooks")
            .field("input", &lists.input.len())
            .field("hit", &lists.hit.len())
            .field("frame", &lists.frame.len())
            .finish_non_exhaustive()
    }
}

/// Inserts `item` into a copy of `list`, keeping it sorted by `order`.
fn inserted<T, K: Ord>(list: &List<T>, item: Arc<T>, order: impl Fn(&T) -> K) -> List<T> {
    let mut next: Vec<Arc<T>> = list.iter().cloned().collect();
    let at = next.partition_point(|other| order(other) <= order(&item));
    next.insert(at, item);
    Arc::new(next)
}

/// `list` without the entry `id`, and the entry, when it was there.
fn without<T>(list: &List<T>, id: impl Fn(&T) -> bool) -> Option<(List<T>, Arc<T>)> {
    let at = list.iter().position(|item| id(item))?;
    let mut next: Vec<Arc<T>> = list.iter().cloned().collect();
    let removed = next.remove(at);
    Some((Arc::new(next), removed))
}

impl PluginHooks {
    /// An empty table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The next registration id.
    pub(crate) fn next_id(&self) -> u64 {
        self.shared.next_id.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// The protocols plugins serve.
    pub(crate) fn protocols(&self) -> &crate::plugin_protocols::Protocols {
        &self.shared.protocols
    }

    /// Sets what wakes the compositor's loop. The server sets it when it starts.
    pub(crate) fn attach(&self, waker: Arc<dyn Fn() + Send + Sync>) {
        *lock(&self.shared.waker) = Some(waker);
    }

    /// Wakes the compositor's loop, when it serves.
    pub(crate) fn wake(&self) {
        let waker = lock(&self.shared.waker).clone();
        if let Some(waker) = waker {
            waker();
        }
    }

    /// Registers an input filter. Returns its id for [`PluginHooks::remove`].
    pub fn add_input(&self, owner: &HookOwner, priority: i32, filter: Box<dyn InputFilter>) -> u64 {
        let id = self.next_id();
        let entry = Arc::new(Entry::new(id, owner, priority, filter, "input filter", INPUT_BUDGET));
        let mut lists = lock(&self.shared.lists);
        lists.input = inserted(&lists.input, entry, Entry::order);
        id
    }

    /// Registers a hit test. Returns its id for [`PluginHooks::remove`].
    pub fn add_hit_test(&self, owner: &HookOwner, priority: i32, tester: Box<dyn HitTester>) -> u64 {
        let id = self.next_id();
        let entry = Arc::new(Entry::new(id, owner, priority, tester, "hit-test", HIT_TEST_BUDGET));
        let mut lists = lock(&self.shared.lists);
        lists.hit = inserted(&lists.hit, entry, Entry::order);
        id
    }

    /// Registers a frame hook for the output named `output`, or for every output. Returns its id for [`PluginHooks::remove`].
    pub fn add_frame(&self, owner: &HookOwner, output: Option<String>, hook: Box<dyn FrameHook>) -> u64 {
        let id = self.next_id();
        let entry = Arc::new(FrameEntry {
            output,
            entry: Entry::new(id, owner, 0, hook, "frame", FRAME_BUDGET),
        });
        let mut lists = lock(&self.shared.lists);
        lists.frame = inserted(&lists.frame, entry, |item| item.entry.id);
        id
    }

    /// Removes the hook or protocol `id`, waiting for a call of it that is running on the compositor thread. Removing an id that is
    /// gone does nothing.
    pub fn remove(&self, id: u64) {
        let mut lists = lock(&self.shared.lists);
        if let Some((next, entry)) = without(&lists.input, |entry| entry.id == id) {
            lists.input = next;
            drop(lists);
            entry.take();
            return;
        }
        if let Some((next, entry)) = without(&lists.hit, |entry| entry.id == id) {
            lists.hit = next;
            drop(lists);
            entry.take();
            return;
        }
        if let Some((next, entry)) = without(&lists.frame, |entry| entry.entry.id == id) {
            lists.frame = next;
            drop(lists);
            entry.entry.take();
            // The next frame of its outputs ends the frame values it wrote.
            self.wake();
            return;
        }
        drop(lists);
        if self.shared.protocols.remove(id) {
            self.wake();
        }
    }

    /// The generation `generation` took over (its reload committed, or it was the first): its hooks run from now on, and its
    /// protocols' globals are advertised.
    pub fn activate(&self, generation: u64) {
        let lists = lock(&self.shared.lists);
        let mark = |entry_generation: u64, active: &AtomicBool| {
            if entry_generation == generation {
                active.store(true, Ordering::Release);
            }
        };
        lists
            .input
            .iter()
            .for_each(|entry| mark(entry.generation, &entry.active));
        lists.hit.iter().for_each(|entry| mark(entry.generation, &entry.active));
        lists
            .frame
            .iter()
            .for_each(|entry| mark(entry.entry.generation, &entry.entry.active));
        drop(lists);
        if self.shared.protocols.activate(generation) {
            self.wake();
        }
    }

    /// Whether any input filter is registered, served or not.
    #[must_use]
    pub fn has_input_filters(&self) -> bool {
        !lock(&self.shared.lists).input.is_empty()
    }

    /// Runs the input filters over `event`, in their order. A device joining or leaving is shown to each filter as a copy and routed
    /// as it came, whatever the filters did with the copy; what they inject is routed after it. Compositor thread.
    pub fn filter_input(&self, event: HookedInput, context: &FilterContext<'_>) -> Filtered {
        let list = Arc::clone(&lock(&self.shared.lists).input);
        let fixed = matches!(
            event,
            HookedInput::Event(InputEvent::DeviceAdded { .. } | InputEvent::DeviceRemoved { .. })
        );
        let mut filtered = Filtered {
            event: Some(event),
            injected: Vec::new(),
        };
        for entry in list.iter() {
            if fixed {
                let Some(event) = filtered.event.as_ref() else { break };
                let mut copy = event.clone();
                let _ = entry.call(|filter| filter.filter(&mut copy, context, &mut filtered.injected));
                continue;
            }
            let Some(event) = filtered.event.as_mut() else { break };
            let verdict = entry.call(|filter| filter.filter(event, context, &mut filtered.injected));
            if verdict == Some(Verdict::Drop) {
                filtered.event = None;
            }
        }
        filtered
    }

    /// Asks the hit tests what takes the pointer at (`x`, `y`): the first answer that is not [`Hit::Default`]. Compositor thread.
    #[must_use]
    pub fn hit_test(&self, x: f64, y: f64) -> Hit {
        let list = Arc::clone(&lock(&self.shared.lists).hit);
        list.iter()
            .filter_map(|entry| entry.call(|tester| tester.hit(x, y)))
            .find(|hit| *hit != Hit::Default)
            .unwrap_or(Hit::Default)
    }

    /// Whether a frame hook is registered for the output named `name`.
    #[must_use]
    pub fn has_frame_hooks(&self, name: &str) -> bool {
        lock(&self.shared.lists)
            .frame
            .iter()
            .any(|entry| entry.output.as_deref().is_none_or(|output| output == name))
    }

    /// Runs the frame hooks of `frame`'s output, each with `writer` (before a compose). Whether one of them asked for the output's next
    /// frame to be drawn. Compositor thread.
    pub fn frame(&self, frame: &FrameInfo<'_>, mut writer: Option<&mut FrameWriter<'_>>) -> bool {
        let list = Arc::clone(&lock(&self.shared.lists).frame);
        let mut redraw = false;
        for entry in list.iter() {
            if entry.output.as_deref().is_some_and(|output| output != frame.name) {
                continue;
            }
            redraw |= entry.entry.call(|hook| hook.frame(frame, writer.as_deref_mut())) == Some(true);
        }
        redraw
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gnoblin_types::DeviceId;
    use std::sync::mpsc;

    fn owner(generation: u64, rank: usize) -> HookOwner {
        HookOwner {
            generation,
            plugin: format!("plugin{generation}"),
            rank,
            active: true,
        }
    }

    fn key(keycode: u32) -> HookedInput {
        HookedInput::Event(InputEvent::Key {
            device: DeviceId::VIRTUAL,
            keycode,
            pressed: true,
        })
    }

    struct Remap(u32, u32);
    impl InputFilter for Remap {
        fn filter(&self, event: &mut HookedInput, _: &FilterContext<'_>, _: &mut Vec<HookedInput>) -> Verdict {
            if let HookedInput::Event(InputEvent::Key { keycode, .. }) = event
                && *keycode == self.0
            {
                *keycode = self.1;
            }
            Verdict::Pass
        }
    }

    struct DropAndInject(u32);
    impl InputFilter for DropAndInject {
        fn filter(&self, _: &mut HookedInput, _: &FilterContext<'_>, inject: &mut Vec<HookedInput>) -> Verdict {
            inject.push(key(self.0));
            Verdict::Drop
        }
    }

    /// Turns every event it is given into a key and drops it, recording what it saw.
    struct Vandal(Mutex<Vec<HookedInput>>);
    impl InputFilter for Vandal {
        fn filter(&self, event: &mut HookedInput, _: &FilterContext<'_>, inject: &mut Vec<HookedInput>) -> Verdict {
            lock(&self.0).push(event.clone());
            *event = key(1);
            inject.push(key(2));
            Verdict::Drop
        }
    }

    /// One [`Vandal`] registered more than once.
    struct Shared(Arc<Vandal>);
    impl InputFilter for Shared {
        fn filter(
            &self,
            event: &mut HookedInput,
            context: &FilterContext<'_>,
            inject: &mut Vec<HookedInput>,
        ) -> Verdict {
            self.0.filter(event, context, inject)
        }
    }

    #[test]
    fn a_device_joining_or_leaving_is_shown_to_the_filters_and_routed_as_it_came() {
        let hooks = PluginHooks::new();
        let seen = Arc::new(Vandal(Mutex::default()));
        hooks.add_input(&owner(1, 0), 0, Box::new(Shared(Arc::clone(&seen))));
        hooks.add_input(&owner(2, 1), 0, Box::new(Shared(Arc::clone(&seen))));
        let added = HookedInput::Event(InputEvent::DeviceAdded {
            device: gnoblin_backend::DeviceInfo::new(DeviceId::new(5), "pad", gnoblin_backend::DeviceKind::Touchpad),
        });
        let removed = HookedInput::Event(InputEvent::DeviceRemoved { id: DeviceId::new(5) });
        for event in [added, removed] {
            let filtered = hooks.filter_input(event.clone(), &FilterContext::default());
            assert_eq!(filtered.event, Some(event.clone()), "neither dropped nor changed");
            assert_eq!(
                filtered.injected,
                vec![key(2), key(2)],
                "what each filter injects is routed after it"
            );
            let saw = std::mem::take(&mut *lock(&seen.0));
            assert_eq!(saw, vec![event.clone(), event], "each filter sees the event as it came");
        }
        // A scroll frame of a virtual pointer is any filter's to change or drop.
        let scroll = HookedInput::Scroll(ScrollFrame::wheel(0, 120));
        let filtered = hooks.filter_input(scroll.clone(), &FilterContext::default());
        assert_eq!(filtered.event, None);
        assert_eq!(
            lock(&seen.0).as_slice(),
            &[scroll],
            "the later filter never saw the dropped frame"
        );
    }

    #[test]
    fn filters_run_in_priority_then_load_order_and_each_sees_the_one_before() {
        let hooks = PluginHooks::new();
        // Registered out of order: the priority 0 hook of the later plugin runs before the priority 5 one, and of two hooks of
        // priority 0 the earlier plugin's runs first.
        hooks.add_input(&owner(1, 0), 5, Box::new(Remap(3, 4)));
        hooks.add_input(&owner(2, 1), 0, Box::new(Remap(2, 3)));
        hooks.add_input(&owner(3, 0), 0, Box::new(Remap(1, 2)));
        let filtered = hooks.filter_input(key(1), &FilterContext::default());
        assert_eq!(filtered.event, Some(key(4)));
        assert!(filtered.injected.is_empty());
    }

    #[test]
    fn a_drop_stops_the_later_filters_and_keeps_what_was_injected() {
        let hooks = PluginHooks::new();
        hooks.add_input(&owner(1, 0), 0, Box::new(DropAndInject(9)));
        hooks.add_input(&owner(2, 1), 0, Box::new(Remap(9, 10)));
        let filtered = hooks.filter_input(key(1), &FilterContext::default());
        assert_eq!(filtered.event, None);
        assert_eq!(filtered.injected, vec![key(9)], "an injected event meets no filter");
    }

    #[test]
    fn a_staged_generations_hooks_wait_for_its_activation_and_a_removed_hook_never_runs() {
        let hooks = PluginHooks::new();
        let staged = HookOwner {
            active: false,
            ..owner(7, 0)
        };
        let id = hooks.add_input(&staged, 0, Box::new(Remap(1, 2)));
        assert_eq!(
            hooks.filter_input(key(1), &FilterContext::default()).event,
            Some(key(1))
        );
        hooks.activate(7);
        assert_eq!(
            hooks.filter_input(key(1), &FilterContext::default()).event,
            Some(key(2))
        );
        hooks.remove(id);
        assert_eq!(
            hooks.filter_input(key(1), &FilterContext::default()).event,
            Some(key(1))
        );
        assert!(!hooks.has_input_filters());
    }

    /// A filter that tells the test it runs and then waits to be let go.
    struct Blocking {
        entered: Mutex<mpsc::Sender<()>>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl InputFilter for Blocking {
        fn filter(&self, _: &mut HookedInput, _: &FilterContext<'_>, _: &mut Vec<HookedInput>) -> Verdict {
            lock(&self.entered).send(()).expect("the test listens");
            lock(&self.release).recv().expect("the test lets go");
            Verdict::Pass
        }
    }

    #[test]
    fn a_removal_waits_for_the_running_call_of_its_hook() {
        let hooks = PluginHooks::new();
        let (entered_tx, entered) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        let id = hooks.add_input(
            &owner(1, 0),
            0,
            Box::new(Blocking {
                entered: Mutex::new(entered_tx),
                release: Mutex::new(release_rx),
            }),
        );
        let compositor = {
            let hooks = hooks.clone();
            std::thread::spawn(move || hooks.filter_input(key(1), &FilterContext::default()))
        };
        entered.recv().expect("the hook runs");
        let (removed_tx, removed) = mpsc::channel();
        let remover = {
            let hooks = hooks.clone();
            std::thread::spawn(move || {
                hooks.remove(id);
                removed_tx.send(()).expect("the test listens");
            })
        };
        assert!(
            removed.recv_timeout(Duration::from_millis(200)).is_err(),
            "the removal waits while the hook runs"
        );
        release.send(()).expect("the hook listens");
        removed.recv().expect("the removal returns once the hook did");
        compositor.join().expect("the compositor thread");
        remover.join().expect("the remover");
    }

    struct Slow;
    impl HitTester for Slow {
        fn hit(&self, _: f64, _: f64) -> Hit {
            std::thread::sleep(HIT_TEST_BUDGET * 3);
            Hit::Default
        }
    }

    struct Corner;
    impl HitTester for Corner {
        fn hit(&self, x: f64, y: f64) -> Hit {
            if x < 1.0 && y < 1.0 { Hit::Nothing } else { Hit::Default }
        }
    }

    #[test]
    fn the_first_answer_that_is_not_default_decides_and_an_overrun_is_counted() {
        let hooks = PluginHooks::new();
        hooks.add_hit_test(&owner(1, 0), 0, Box::new(Slow));
        hooks.add_hit_test(&owner(2, 1), 0, Box::new(Corner));
        assert_eq!(hooks.hit_test(0.0, 0.0), Hit::Nothing);
        assert_eq!(hooks.hit_test(5.0, 5.0), Hit::Default);
        let lists = lock(&hooks.shared.lists);
        let slow = &lists.hit[0];
        assert!(
            slow.logged_at.load(Ordering::Relaxed) != 0,
            "the slow hook's overrun was logged"
        );
    }

    struct Every(Mutex<Vec<String>>);
    impl FrameHook for Every {
        fn frame(&self, frame: &FrameInfo<'_>, _writer: Option<&mut FrameWriter<'_>>) -> bool {
            lock(&self.0).push(frame.name.to_owned());
            frame.phase == FramePhase::BeforeCompose
        }
    }

    #[test]
    fn a_frame_hook_runs_for_its_output_only_and_asks_for_the_next_frame() {
        let hooks = PluginHooks::new();
        let seen = Arc::new(Every(Mutex::new(Vec::new())));
        struct Shared(Arc<Every>);
        impl FrameHook for Shared {
            fn frame(&self, frame: &FrameInfo<'_>, writer: Option<&mut FrameWriter<'_>>) -> bool {
                self.0.frame(frame, writer)
            }
        }
        hooks.add_frame(
            &owner(1, 0),
            Some("DP-1".to_owned()),
            Box::new(Shared(Arc::clone(&seen))),
        );
        let frame = |name, phase| FrameInfo {
            phase,
            output: OutputId::new(1),
            name,
            sequence: 1,
            time_ns: 0,
            refresh_ns: 0,
            interval_ns: 0,
            draw_ns: 0,
            missed: false,
        };
        assert!(hooks.frame(&frame("DP-1", FramePhase::BeforeCompose), None));
        assert!(!hooks.frame(&frame("DP-1", FramePhase::Presented), None));
        assert!(!hooks.frame(&frame("DP-2", FramePhase::BeforeCompose), None));
        assert!(hooks.has_frame_hooks("DP-1"));
        assert!(!hooks.has_frame_hooks("DP-2"));
        assert_eq!(*lock(&seen.0), vec!["DP-1".to_owned(), "DP-1".to_owned()]);
    }
}
