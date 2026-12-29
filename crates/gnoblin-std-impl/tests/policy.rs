#![allow(unsafe_code)]
//! The window policy of the native std (`policy.toml`), held to the cases of the removed TypeScript library's tests (`stock_focus`,
//! `window_policy`, `client_requests`, `reposition` and `input`) that this module answers.
//!
//! Each test makes the policy's services through the object protocol over the real core, the real `libgnoblin-std` and the fake compositor
//! (`ui/rig.rs`), plays the same compositor events the TypeScript tests played (a pointer edge on a window, a request, a key, a gesture) and
//! reads what the plugin would have read: the seat's focus, the windows' rectangles and flags, the order of the windows. The focus timers run on
//! a clock the test moves with the plugin's own (`focus_policy.now`), as the TypeScript tests moved theirs.
//!
//! **Allowances** (each is where it is made): the pure `focus_decision` cases are the TypeScript ones; `edgeTilingEnabled` and the thrown
//! `TypeError` of an unknown event have no native counterpart (an enum cannot hold an unknown word).

#[path = "ui/rig.rs"]
mod rig;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gnoblin_core_abi as abi;
use gnoblin_object::Val;
use gnoblin_testkit::compositor::ROOT;
use gnoblin_tree_client::tree_mirror::{MirrorValue, TxOp};
use rig::{LEFT, Rig, W, b, callback, d, en, t};

const SEAT: u64 = 21;

macro_rules! veq {
    ($a:expr, $b:expr $(, $($message:tt)+)?) => {
        assert_eq!(format!("{:?}", $a), format!("{:?}", $b) $(, $($message)+)?)
    };
}

fn record(fields: Vec<Val>) -> Val {
    Val::Record { class: 0, fields }
}

fn none() -> Val {
    Val::None
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> Val {
    record(vec![d(x), d(y), d(w), d(h)])
}

/// What the seat's keyboard is on: a node, or 0.
fn focus_of(rig: &Rig) -> u64 {
    match rig.comp.value(SEAT, "focus") {
        Some(MirrorValue::Node(node)) => node,
        _ => 0,
    }
}

fn rect_of(rig: &Rig, id: u64) -> (f64, f64, f64, f64) {
    let n = |key: &str| rig.comp.number(id, key);
    (n("x"), n("y"), n("width"), n("height"))
}

/// The windows back to front, as the root holds them.
fn order(rig: &Rig, windows: &[u64]) -> Vec<u64> {
    rig.comp
        .children(ROOT)
        .into_iter()
        .filter(|id| windows.contains(id))
        .collect()
}

fn set(rig: &mut Rig, id: u64, key: &str, value: MirrorValue) {
    rig.external(id, key, value);
    rig.settle();
}

/// A timed write of a number the library sent: the value the compositor plays to, over how long, along which samples.
struct Timed {
    to: f64,
    seconds: f64,
    samples: Vec<f64>,
}

impl Timed {
    /// Where the compositor draws the property `elapsed_ms` into the write, having drawn `from` when the write began: it plays a
    /// straight line between two samples of the curve. The fake compositor plays nothing, so a test asks what the real one would draw.
    fn drawn(&self, from: f64, elapsed_ms: f64) -> f64 {
        let steps = self.samples.len() - 1;
        let at = (elapsed_ms / 1000.0 / self.seconds).clamp(0.0, 1.0) * steps as f64;
        let step = (at.floor() as usize).min(steps - 1);
        let progress = self.samples[step] + (self.samples[step + 1] - self.samples[step]) * (at - step as f64);
        from + (self.to - from) * progress
    }
}

/// The last timed write of the number `key` of node `id` that the library sent. The tree holds the value it plays to from that write on.
fn timed(rig: &Rig, id: u64, key: &str) -> Timed {
    rig.comp
        .ops_since(0)
        .into_iter()
        .rev()
        .find_map(|op| match op {
            TxOp::Set {
                node,
                key: written,
                value: MirrorValue::Double(to),
                seconds: Some(seconds),
                samples: Some(samples),
                ..
            } if node == id && written == key => Some(Timed { to, seconds, samples }),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no timed write of {id}.{key}"))
}

/// The places of `focus_settings`' fields.
const MODE: usize = 0;
const NEW_WINDOWS: usize = 1;
const RAISE: usize = 2;
const AUTO_RAISE: usize = 3;
const DELAY: usize = 4;
const REST: usize = 5;

/// Sets std's focus settings (`focus_policy.settings`) as the bundled `window-state` plugin does from its block: the defaults, with
/// the fields `change` names by their place.
fn focus_settings(rig: &Rig, change: &[(usize, Val)]) {
    let mut fields = vec![en(1), en(2), b(true), b(false), d(500.0), b(false)];
    for (at, value) in change {
        fields[*at] = value.clone();
    }
    focus_policy(rig).set("settings", record(fields));
}

fn edge(rig: &mut Rig, window: u64, kind: &str) {
    rig.comp.pointer(
        window,
        kind,
        5.0,
        5.0,
        if kind == "press" || kind == "release" { LEFT } else { 0 },
    );
    rig.settle();
}

/// The plugin's clock the policy's timers run by, with the compositor's moved together.
struct Clock {
    now: Rc<Cell<f64>>,
}

impl Clock {
    fn give(rig: &Rig, service: &W) -> Clock {
        let now = Rc::new(Cell::new(1000.0));
        let read = Rc::clone(&now);
        service.set("now", callback(move |_| Ok(Val::Double(read.get()))));
        let _ = rig;
        Clock { now }
    }

    fn advance(&self, rig: &mut Rig, ms: u64) {
        self.now.set(self.now.get() + ms as f64);
        rig.advance(ms);
    }
}

fn focus_policy(rig: &Rig) -> W {
    rig.make("focus_policy", &[])
}

fn started_focus(rig: &Rig) -> (W, Clock) {
    let focus = focus_policy(rig);
    let clock = Clock::give(rig, &focus);
    focus.call("start", &[]);
    (focus, clock)
}

fn settings(mode: u32, new_windows: u32, raise: bool, auto: bool, delay: f64, rest: bool) -> Val {
    record(vec![en(mode), en(new_windows), b(raise), b(auto), d(delay), b(rest)])
}

fn event(kind: u32, fields: &[(usize, Val)]) -> Val {
    let mut all = vec![en(kind), Val::None, Val::None, Val::None, Val::None];
    for (at, value) in fields {
        all[*at] = value.clone();
    }
    record(all)
}

fn action(value: &Val) -> String {
    let Val::Record { fields, .. } = value else {
        panic!("a record, got {value:?}");
    };
    let show = |value: &Val| match value {
        Val::Bool(flag) => flag.to_string(),
        Val::Double(number) => format!("{number}"),
        Val::None => "null".to_owned(),
        other => panic!("{other:?}"),
    };
    fields.iter().map(show).collect::<Vec<_>>().join("/")
}

// ---- the focus decisions, pure ------------------------------------------------------------------------------------------------------

#[test]
fn the_focus_decision_is_a_pure_function_of_the_settings_and_one_event() {
    let rig = Rig::scratch_policy(0);
    let decide =
        |settings: Val, event: Val| action(&rig.function("focus_policy", "focus_decision", &[settings, event]));
    let (click, sloppy, follow) = (1, 2, 3);
    let (allow, prevent) = (1, 2);
    let base = |mode| settings(mode, prevent, true, false, 500.0, false);
    let (added, enter, motion, leave, press) = (1, 2, 3, 4, 5);
    let from = |launcher: bool| event(added, &[(1, b(launcher))]);
    let held = |kind, held: bool| event(kind, &[(2, b(held))]);
    let leaving = |focused: bool, here: bool| event(leave, &[(3, b(here)), (4, b(focused))]);
    veq!(decide(base(click), from(false)), "true/false/true/null/null");
    veq!(decide(base(click), from(true)), "false/false/false/null/null");
    veq!(
        decide(settings(click, allow, true, false, 500.0, false), from(true)),
        "true/false/true/null/null"
    );
    veq!(decide(base(click), event(press, &[])), "true/false/true/null/null");
    veq!(
        decide(settings(click, prevent, false, false, 500.0, false), event(press, &[])),
        "true/false/false/null/null"
    );
    veq!(decide(base(click), held(enter, false)), "false/false/false/null/null");
    veq!(decide(base(sloppy), held(enter, false)), "true/false/false/null/null");
    veq!(decide(base(sloppy), held(motion, false)), "true/false/false/null/null");
    veq!(decide(base(follow), held(motion, false)), "false/false/false/null/null");
    veq!(decide(base(sloppy), held(enter, true)), "false/false/false/null/null");
    let auto = settings(sloppy, prevent, true, true, 500.0, false);
    veq!(decide(auto.clone(), held(enter, false)), "true/false/false/null/500");
    veq!(decide(auto, held(motion, false)), "true/false/false/null/null");
    let rests = settings(sloppy, prevent, true, false, 500.0, true);
    veq!(decide(rests, held(enter, false)), "false/false/false/200/null");
    veq!(decide(base(follow), leaving(true, false)), "false/true/false/null/null");
    veq!(
        decide(base(follow), leaving(false, false)),
        "false/false/false/null/null"
    );
    veq!(decide(base(follow), leaving(true, true)), "false/false/false/null/null");
    veq!(
        decide(base(sloppy), leaving(true, false)),
        "false/false/false/null/null"
    );
}

#[test]
fn the_focus_predicates_answer_for_the_settings() {
    let rig = Rig::scratch_policy(0);
    let call = |name: &str, args: &[Val]| rig.function("focus_policy", name, args);
    let hover = settings(2, 2, true, false, 500.0, false);
    veq!(call("opens_focused", &[hover.clone(), b(true)]), b(false));
    veq!(call("hover_focus", &[hover.clone(), b(true), b(false)]), b(true));
    veq!(call("hover_focus", &[hover.clone(), b(false), b(true)]), b(false));
    veq!(call("rest_focus", std::slice::from_ref(&hover)), b(false));
    veq!(call("leave_clears", &[hover]), b(false));
    let strict = settings(3, 2, true, false, 500.0, true);
    veq!(call("hover_focus", &[strict.clone(), b(true), b(false)]), b(false));
    veq!(call("rest_focus", std::slice::from_ref(&strict)), b(true));
    veq!(call("leave_clears", &[strict]), b(true));
}

#[test]
fn the_settings_are_the_defaults_until_a_plugin_sets_them_and_a_value_out_of_range_is_refused() {
    let rig = Rig::scratch_policy(0);
    let focus = focus_policy(&rig);
    let read = |focus: &W| match focus.get("settings") {
        Val::Record { fields, .. } => fields,
        other => panic!("{other:?}"),
    };
    veq!(read(&focus)[MODE], en(1), "no plugin set them: click focus");
    focus_settings(&rig, &[(MODE, en(2))]);
    veq!(read(&focus)[MODE], en(2));
    focus_settings(&rig, &[(MODE, en(3)), (NEW_WINDOWS, en(1)), (DELAY, d(40.0))]);
    let fields = read(&focus);
    veq!(
        (fields[MODE].clone(), fields[NEW_WINDOWS].clone(), fields[DELAY].clone()),
        (en(3), en(1), d(40.0)),
        "every plugin reads the settings one plugin set"
    );
    let member = focus
        .api
        .member(focus.class, abi::MEMBER_PROPERTY, "settings")
        .expect("settings");
    let negative = record(vec![en(1), en(2), b(true), b(false), d(-1.0), b(false)]);
    assert!(
        focus.api.set(focus.obj, member, &negative).is_err(),
        "a negative auto-raise delay is refused"
    );
    veq!(read(&focus)[DELAY], d(40.0), "a refused value changes nothing");
}

// ---- the focus policy, through the plugin ----------------------------------------------------------------------------------------------

#[test]
fn a_new_window_takes_focus_and_a_window_from_before_the_policy_does_not() {
    let mut rig = Rig::scratch_policy(2);
    let (_focus, _clock) = started_focus(&rig);
    rig.settle();
    veq!(focus_of(&rig), 0, "the windows already there are left alone");
    rig.comp.create_window(8, "kitty", "plugin");
    rig.settle();
    veq!(focus_of(&rig), 8);
}

#[test]
fn nothing_answers_before_start() {
    let mut rig = Rig::scratch_policy(2);
    let _focus = focus_policy(&rig);
    rig.comp.create_window(8, "kitty", "plugin");
    rig.settle();
    edge(&mut rig, 3, "press");
    veq!(focus_of(&rig), 0, "the policy has not started");
}

#[test]
fn a_click_focuses_the_window_and_raises_it_when_raise_on_click_is_on() {
    let mut rig = Rig::scratch_policy(2);
    let (_focus, _clock) = started_focus(&rig);
    edge(&mut rig, 4, "press");
    edge(&mut rig, 4, "release");
    veq!(focus_of(&rig), 4);
    veq!(order(&rig, &[3, 4]), [3, 4], "the topmost window needs no raise");
    edge(&mut rig, 3, "press");
    edge(&mut rig, 3, "release");
    veq!(focus_of(&rig), 3);
    veq!(order(&rig, &[3, 4]), [4, 3], "window 3 is raised");
}

#[test]
fn a_click_only_focuses_when_the_settings_turn_raise_on_click_off() {
    let mut rig = Rig::scratch_policy(2);
    focus_settings(&rig, &[(RAISE, b(false))]);
    let (_focus, _clock) = started_focus(&rig);
    edge(&mut rig, 3, "press");
    veq!(focus_of(&rig), 3);
    veq!(order(&rig, &[3, 4]), [3, 4]);
}

#[test]
fn click_mode_ignores_the_pointer_over_a_window() {
    let mut rig = Rig::scratch_policy(2);
    let (_focus, _clock) = started_focus(&rig);
    edge(&mut rig, 4, "enter");
    edge(&mut rig, 4, "motion");
    veq!(focus_of(&rig), 0);
}

#[test]
fn sloppy_focus_follows_the_pointer_on_entry_and_keeps_focus_on_leave() {
    let mut rig = Rig::scratch_policy(2);
    focus_settings(&rig, &[(MODE, en(2))]);
    let (_focus, _clock) = started_focus(&rig);
    edge(&mut rig, 4, "enter");
    veq!(focus_of(&rig), 4);
    edge(&mut rig, 3, "leave");
    veq!(focus_of(&rig), 4, "sloppy focus keeps the focus where it was");
    edge(&mut rig, 4, "leave");
    veq!(focus_of(&rig), 4);
}

#[test]
fn follow_mouse_focuses_on_entry_only_and_clears_focus_when_the_pointer_leaves_the_focused_window() {
    let mut rig = Rig::scratch_policy(2);
    focus_settings(&rig, &[(MODE, en(3))]);
    let (_focus, _clock) = started_focus(&rig);
    edge(&mut rig, 4, "enter");
    edge(&mut rig, 4, "motion");
    veq!(focus_of(&rig), 4);
    edge(&mut rig, 3, "leave");
    veq!(focus_of(&rig), 4, "window 3 is not the focused one");
    edge(&mut rig, 4, "leave");
    veq!(focus_of(&rig), 0, "the pointer left the focused window");
}

#[test]
fn a_window_pressed_holds_hover_focus_until_the_button_is_released() {
    let mut rig = Rig::scratch_policy(2);
    focus_settings(&rig, &[(MODE, en(2))]);
    let (_focus, _clock) = started_focus(&rig);
    edge(&mut rig, 3, "press");
    veq!(focus_of(&rig), 3);
    edge(&mut rig, 4, "enter");
    veq!(focus_of(&rig), 3, "a button is held");
    edge(&mut rig, 3, "release");
    edge(&mut rig, 4, "leave");
    edge(&mut rig, 4, "enter");
    veq!(focus_of(&rig), 4);
}

#[test]
fn auto_raise_lifts_the_hovered_focused_window_after_the_delay_unless_the_pointer_left() {
    let mut rig = Rig::scratch_policy(2);
    focus_settings(&rig, &[(MODE, en(2)), (AUTO_RAISE, b(true)), (DELAY, d(40.0))]);
    let (_focus, clock) = started_focus(&rig);
    edge(&mut rig, 3, "enter");
    veq!(focus_of(&rig), 3, "entering focuses at once; the raise waits");
    veq!(order(&rig, &[3, 4]), [3, 4]);
    clock.advance(&mut rig, 80);
    veq!(
        order(&rig, &[3, 4]),
        [4, 3],
        "after the delay the focused window is raised"
    );
    edge(&mut rig, 4, "enter");
    edge(&mut rig, 3, "enter");
    edge(&mut rig, 3, "leave");
    clock.advance(&mut rig, 80);
    veq!(order(&rig, &[3, 4]), [4, 3], "a leave cancels the pending raise");
}

#[test]
fn auto_raise_is_off_by_default_and_a_window_that_lost_focus_is_not_raised() {
    let mut rig = Rig::scratch_policy(2);
    focus_settings(&rig, &[(MODE, en(2))]);
    let (_focus, clock) = started_focus(&rig);
    edge(&mut rig, 3, "enter");
    clock.advance(&mut rig, 30);
    veq!(order(&rig, &[3, 4]), [3, 4], "auto_raise is false");
    focus_settings(&rig, &[(MODE, en(2)), (AUTO_RAISE, b(true)), (DELAY, d(40.0))]);
    edge(&mut rig, 4, "leave");
    edge(&mut rig, 3, "enter");
    set(&mut rig, SEAT, "focus", MirrorValue::Node(4));
    clock.advance(&mut rig, 80);
    veq!(
        order(&rig, &[3, 4]),
        [3, 4],
        "the compositor gave the focus to window 4 first"
    );
}

#[test]
fn a_pointer_rest_focuses_after_the_rest_time_and_a_leave_cancels_it() {
    let mut rig = Rig::scratch_policy(2);
    focus_settings(&rig, &[(MODE, en(2)), (REST, b(true))]);
    let (_focus, clock) = started_focus(&rig);
    edge(&mut rig, 4, "enter");
    veq!(focus_of(&rig), 0, "a rest is not an entry");
    clock.advance(&mut rig, 260);
    veq!(focus_of(&rig), 4);
    edge(&mut rig, 3, "enter");
    edge(&mut rig, 3, "leave");
    clock.advance(&mut rig, 260);
    veq!(focus_of(&rig), 4, "the pointer left before it rested");
}

#[test]
fn with_no_clock_given_the_delays_run_by_the_cores_clock_and_a_restart_keeps_it() {
    // The plugin gave `now` to no one: the delays are due on the clock that wakes the toolkit for them, which is the one `Rig::advance` moves.
    let mut rig = Rig::scratch_policy(2);
    focus_settings(&rig, &[(MODE, en(2)), (AUTO_RAISE, b(true)), (DELAY, d(40.0))]);
    let focus = focus_policy(&rig);
    focus.call("start", &[]);
    edge(&mut rig, 3, "enter");
    veq!(
        order(&rig, &[3, 4]),
        [3, 4],
        "entering focuses at once; the raise waits"
    );
    rig.advance(30);
    veq!(order(&rig, &[3, 4]), [3, 4], "the delay is not over");
    rig.advance(50);
    veq!(
        order(&rig, &[3, 4]),
        [4, 3],
        "after the delay the focused window is raised"
    );
    focus.call("stop", &[]);
    focus.call("start", &[]);
    edge(&mut rig, 4, "enter");
    rig.advance(80);
    veq!(
        order(&rig, &[3, 4]),
        [3, 4],
        "a policy started again measures its delays by the same clock"
    );
}

// ---- the requests of windows ----------------------------------------------------------------------------------------------------------

fn started_state(rig: &Rig) -> W {
    let state = rig.make("window_state", &[]);
    state.call("start", &[]);
    state
}

fn request(rig: &mut Rig, window: u64, name: &str) {
    rig.comp.request(window, name, 0.0, 0.0);
    rig.settle();
}

#[test]
fn a_maximise_request_fills_the_work_area_and_unmaximise_returns_the_floating_rectangle() {
    let mut rig = Rig::scratch_policy(1);
    let _state = started_state(&rig);
    let before = rect_of(&rig, 3);
    request(&mut rig, 3, "maximize");
    veq!(rig.comp.flag(3, "maximised"), Some(true));
    veq!(rect_of(&rig, 3), (0.0, 0.0, 1000.0, 800.0));
    request(&mut rig, 3, "maximize");
    veq!(
        rect_of(&rig, 3),
        (0.0, 0.0, 1000.0, 800.0),
        "a second request changes nothing"
    );
    request(&mut rig, 3, "unmaximize");
    veq!(rig.comp.flag(3, "maximised"), Some(false));
    veq!(rect_of(&rig, 3), before);
}

/// A curve under test: its `motion_easing` value, its name and its formula.
type CurveCase = (u32, &'static str, fn(f64) -> f64);

#[test]
fn the_maximise_motion_runs_for_the_duration_and_along_the_curve_a_plugin_sets() {
    // `motion_easing`, counted from 1: linear, ease-out-quad, ease-out-cubic, ease-out-expo.
    let curves: [CurveCase; 4] = [
        (1, "linear", |t| t),
        (2, "ease-out-quad", |t| 1.0 - (1.0 - t) * (1.0 - t)),
        (3, "ease-out-cubic", |t| 1.0 - (1.0 - t).powi(3)),
        (4, "ease-out-expo", |t| 1.0 - 2f64.powf(-10.0 * t)),
    ];
    for (value, name, curve) in curves {
        let mut rig = Rig::scratch_policy(1);
        let state = started_state(&rig);
        state.set("maximise_motion", b(true));
        state.set("maximise_duration", d(1000.0));
        state.set("maximise_easing", en(value));
        let (_, _, floating, _) = rect_of(&rig, 3);
        request(&mut rig, 3, "maximize");
        veq!(rig.comp.flag(3, "maximised"), Some(true));
        // The compositor draws the motion from its own clock: the tree holds the work area from the first write, and the library
        // asks for the way there once, over the duration, as the samples of the curve.
        let area = (0.0, 0.0, 1000.0, 800.0);
        veq!(
            rect_of(&rig, 3),
            area,
            "{name}: the tree holds the work area from the first write"
        );
        let width = timed(&rig, 3, "width");
        veq!(width.to, 1000.0, "{name}: the write is the work area's width");
        assert!(
            (width.seconds - 1.0).abs() < 1e-9,
            "{name}: the write takes the duration, {} s",
            width.seconds
        );
        // The library's curve is exact at both ends; the formula of ease-out-expo is 1 - 2^-10 at its end, which is why the
        // tolerance is a thousandth.
        let steps = width.samples.len() - 1;
        for (step, sample) in width.samples.iter().enumerate() {
            let wanted = curve(step as f64 / steps as f64);
            assert!(
                (sample - wanted).abs() <= 1e-3,
                "{name}: sample {step} of {steps} is {sample}, the curve has {wanted}"
            );
        }
        let sent = rig.comp.timed_sets();
        let mut elapsed = 0u32;
        for step in [100u32, 100, 200, 200, 200, 200] {
            rig.advance(u64::from(step));
            elapsed += step;
            let drawn = width.drawn(floating, f64::from(elapsed));
            let wanted = floating + (1000.0 - floating) * curve(f64::from(elapsed) / 1000.0);
            assert!(
                (drawn - wanted).abs() <= 2.0,
                "{name}: after {elapsed} ms of 1000 the window is drawn {drawn} wide, the curve has {wanted:.1}"
            );
            veq!(
                rect_of(&rig, 3),
                area,
                "{name}: the tree holds the work area while the motion plays"
            );
        }
        rig.advance(300);
        veq!(
            rect_of(&rig, 3),
            area,
            "{name}: the motion ends on the work area exactly, after its duration"
        );
        assert_eq!(
            rig.comp.timed_sets(),
            sent,
            "{name}: the library wrote the motion once, and nothing again while it played"
        );
    }
}

/// The longest a write that lands at once may take, in seconds: the shortest a timed write can be.
const LANDING: f64 = 0.001;

#[test]
fn with_reduced_motion_a_maximise_and_an_unmaximise_land_at_once_and_the_compositor_presents_them() {
    let mut rig = Rig::scratch_policy(1);
    let state = started_state(&rig);
    state.set("maximise_motion", b(true));
    state.set("maximise_duration", d(1000.0));
    set(&mut rig, SEAT, "reduced_motion", MirrorValue::Bool(true));
    let floating = rect_of(&rig, 3);
    let area = (0.0, 0.0, 1000.0, 800.0);
    request(&mut rig, 3, "maximize");
    veq!(rect_of(&rig, 3), area, "the tree holds the work area at once");
    for key in ["x", "y", "width", "height"] {
        let write = timed(&rig, 3, key);
        assert!(
            write.seconds <= LANDING,
            "the maximise writes {key} as one that lands at once, not over {} s",
            write.seconds
        );
    }
    veq!(timed(&rig, 3, "width").to, area.2);
    let sent = rig.comp.timed_sets();
    rig.advance(1500);
    assert_eq!(rig.comp.timed_sets(), sent, "nothing plays afterwards");
    request(&mut rig, 3, "unmaximize");
    veq!(
        rect_of(&rig, 3),
        floating,
        "the unmaximise lands on the floating rectangle at once"
    );
    let width = timed(&rig, 3, "width");
    assert!(
        width.seconds <= LANDING,
        "the unmaximise lands at once, not over {} s",
        width.seconds
    );
    veq!(width.to, floating.2);
}

#[test]
fn a_maximise_with_the_motion_off_is_a_plain_write_whatever_the_motion_preference() {
    let mut rig = Rig::scratch_policy(1);
    let _state = started_state(&rig);
    set(&mut rig, SEAT, "reduced_motion", MirrorValue::Bool(true));
    request(&mut rig, 3, "maximize");
    veq!(rect_of(&rig, 3), (0.0, 0.0, 1000.0, 800.0));
    assert_eq!(rig.comp.timed_sets(), 0, "with the setting off no write is timed");
}

#[test]
fn a_maximise_duration_outside_one_to_ten_thousand_milliseconds_is_refused_whoever_sets_it() {
    let rig = Rig::scratch_policy(1);
    let state = started_state(&rig);
    veq!(state.get("maximise_duration"), d(250.0), "the default");
    for refused in [0.0, 0.5, 10_001.0, 60_000.0, -5.0, f64::NAN, f64::INFINITY] {
        let error = state
            .try_set("maximise_duration", d(refused))
            .expect_err("a duration outside the range is refused");
        assert!(
            error
                .to_string()
                .contains("takes a number of milliseconds from 1 to 10000"),
            "{refused}: {error}"
        );
        veq!(
            state.get("maximise_duration"),
            d(250.0),
            "a refused value changes nothing"
        );
    }
    for accepted in [1.0, 10_000.0] {
        state.set("maximise_duration", d(accepted));
        veq!(
            state.get("maximise_duration"),
            d(accepted),
            "the ends of the range are taken"
        );
    }
}

/// The state record of window `node`, as `client_state.of` gives it.
fn client_state(rig: &Rig, node: u64) -> W {
    match rig.function("client_state", "of", &[rig.client(node)]) {
        Val::Object { class, obj } => W {
            api: rig.api,
            class,
            obj,
        },
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_maximised_window_fills_the_output_whatever_bars_say_and_follows_the_area_a_plugin_publishes() {
    let mut rig = Rig::scratch_policy(1);
    let list = rig.make("workspaces", &[]);
    let main = rig.make("workspace", &[("id", t("main"))]);
    list.call("add", &[main.val()]);
    rig.settle();
    let _state = started_state(&rig);
    // A bar's exclusive zone of 40 on the top edge and a plugin's own bar of 30 on it, which the compositor publishes on the screen
    // node as the 70 it adds up to, and a 28 pixel titlebar.
    rig.make("desks", &[]).call(
        "reserve",
        &[Val::Uint(20), Val::Uint(30), Val::Uint(0), Val::Uint(0), Val::Uint(0)],
    );
    set(&mut rig, 20, "reserved", MirrorValue::List(vec![70.0, 0.0, 0.0, 0.0]));
    client_state(&rig, 3).set("inset", record(vec![d(28.0), d(0.0), d(0.0), d(0.0)]));
    rig.settle();
    request(&mut rig, 3, "maximize");
    veq!(
        rect_of(&rig, 3),
        (0.0, 28.0, 1000.0, 772.0),
        "the bars are facts: the frame starts at the output's edge and the content below the titlebar"
    );
    // What a plugin that keeps windows off bars publishes: the output less the two bars.
    set(&mut rig, 20, "area", MirrorValue::List(vec![0.0, 70.0, 1000.0, 730.0]));
    veq!(
        rect_of(&rig, 3),
        (0.0, 98.0, 1000.0, 702.0),
        "the maximised window follows the published area"
    );
    set(&mut rig, 20, "area", MirrorValue::List(vec![]));
    veq!(
        rect_of(&rig, 3),
        (0.0, 28.0, 1000.0, 772.0),
        "an area published empty is the whole output again"
    );
}

/// What the library has written as the plugins' reservation on screen node 20.
fn reserve_of(rig: &Rig) -> Option<MirrorValue> {
    rig.comp.value(20, "reserve")
}

#[test]
fn a_plugins_reservation_is_written_whole_and_replaced_by_its_next_one_and_zero_gives_it_back() {
    let mut rig = Rig::scratch_policy(1);
    let _state = started_state(&rig);
    let desks = rig.make("desks", &[]);
    let reserve = |top, right, bottom, left| {
        desks.call(
            "reserve",
            &[
                Val::Uint(20),
                Val::Uint(top),
                Val::Uint(right),
                Val::Uint(bottom),
                Val::Uint(left),
            ],
        )
    };
    reserve(30, 0, 0, 0);
    rig.settle();
    veq!(reserve_of(&rig), Some(MirrorValue::List(vec![30.0, 0.0, 0.0, 0.0])));
    reserve(0, 0, 0, 48);
    rig.settle();
    veq!(
        reserve_of(&rig),
        Some(MirrorValue::List(vec![0.0, 0.0, 0.0, 48.0])),
        "the next call replaces the plugin's share: it does not add to it"
    );
    reserve(0, 0, 0, 0);
    rig.settle();
    veq!(
        reserve_of(&rig),
        Some(MirrorValue::List(vec![])),
        "all four sides at 0 give the room back"
    );
}

#[test]
fn set_insets_is_a_reservation_of_the_top_and_the_bottom_that_replaces_the_plugins_share() {
    let mut rig = Rig::scratch_policy(1);
    let _state = started_state(&rig);
    let desks = rig.make("desks", &[]);
    desks.call("set_insets", &[Val::Uint(20), d(30.4), d(8.6)]);
    rig.settle();
    veq!(
        reserve_of(&rig),
        Some(MirrorValue::List(vec![30.0, 0.0, 9.0, 0.0])),
        "top and bottom, in whole pixels"
    );
    desks.call(
        "reserve",
        &[Val::Uint(20), Val::Uint(0), Val::Uint(0), Val::Uint(0), Val::Uint(48)],
    );
    rig.settle();
    veq!(
        reserve_of(&rig),
        Some(MirrorValue::List(vec![0.0, 0.0, 0.0, 48.0])),
        "the plugin has one share, whichever call made it"
    );
    assert!(desks.try_call("set_insets", &[Val::Uint(20), d(-1.0), d(0.0)]).is_err());
}

#[test]
fn a_reservation_on_what_is_not_an_output_or_past_what_an_inset_holds_is_refused() {
    let rig = Rig::scratch_policy(1);
    let _state = started_state(&rig);
    let desks = rig.make("desks", &[]);
    let not_an_output = desks.try_call(
        "reserve",
        &[Val::Uint(3), Val::Uint(30), Val::Uint(0), Val::Uint(0), Val::Uint(0)],
    );
    assert!(not_an_output.is_err(), "node 3 is a window");
    let too_much = desks.try_call(
        "reserve",
        &[
            Val::Uint(20),
            Val::Uint(u64::from(u32::MAX)),
            Val::Uint(0),
            Val::Uint(0),
            Val::Uint(0),
        ],
    );
    assert!(too_much.is_err(), "a side past what an inset holds");
}

#[test]
fn a_fullscreen_request_covers_the_output_and_goes_on_top() {
    let mut rig = Rig::scratch_policy(2);
    let _state = started_state(&rig);
    let before = rect_of(&rig, 3);
    request(&mut rig, 3, "fullscreen");
    veq!(rig.comp.flag(3, "fullscreen"), Some(true));
    veq!(rect_of(&rig, 3), (0.0, 0.0, 1000.0, 800.0));
    veq!(order(&rig, &[3, 4]), [4, 3]);
    request(&mut rig, 3, "unfullscreen");
    veq!(rect_of(&rig, 3), before);
}

#[test]
fn maximise_restore_and_fullscreen_write_every_side_of_their_rectangle_even_one_the_window_held() {
    // A client may draw a size of its own while the plugin answers a request: the compositor holds that size before the plugin has
    // heard of it. A maximise, a restore, a fullscreen and its end each write every side of the rectangle they give, so the window gets
    // all of it, not only the sides that differ from what the plugin last heard.
    let mut rig = Rig::scratch_policy(1);
    let _state = started_state(&rig);
    let floating = (0.0, 0.0, 1000.0, 500.0);
    for (key, value) in [
        ("x", floating.0),
        ("y", floating.1),
        ("width", floating.2),
        ("height", floating.3),
    ] {
        set(&mut rig, 3, key, MirrorValue::Double(value));
    }
    for (ask, flag, on, want) in [
        ("maximize", "maximised", true, (0.0, 0.0, 1000.0, 800.0)),
        ("unmaximize", "maximised", false, floating),
        ("fullscreen", "fullscreen", true, (0.0, 0.0, 1000.0, 800.0)),
        ("unfullscreen", "fullscreen", false, floating),
    ] {
        // The client drew 973 wide, which the plugin has not heard: it still reads the width it asks for.
        rig.comp.preset(3, "width", MirrorValue::Double(973.0));
        request(&mut rig, 3, ask);
        veq!(rig.comp.flag(3, flag), Some(on));
        veq!(rect_of(&rig, 3), want, "{ask}");
    }
}

#[test]
fn a_fullscreen_window_keeps_the_top_when_another_is_raised() {
    let mut rig = Rig::scratch_policy(2);
    let _state = started_state(&rig);
    request(&mut rig, 4, "fullscreen");
    request(&mut rig, 3, "raise");
    veq!(
        order(&rig, &[3, 4]),
        [3, 4],
        "the fullscreen window is put back over it"
    );
}

#[test]
fn minimising_the_focused_window_hands_the_keyboard_to_the_topmost_sibling_that_shows() {
    let mut rig = Rig::scratch_policy(3);
    let _state = started_state(&rig);
    set(&mut rig, SEAT, "focus", MirrorValue::Node(5));
    request(&mut rig, 5, "minimize");
    veq!(rig.comp.flag(5, "minimised"), Some(true));
    veq!(focus_of(&rig), 4);
    request(&mut rig, 3, "minimize");
    veq!(focus_of(&rig), 4, "a window that did not hold the keyboard leaves it");
    request(&mut rig, 4, "minimize");
    veq!(focus_of(&rig), 0, "nobody is left to take it");
    set(&mut rig, SEAT, "focus", MirrorValue::Node(0));
    request(&mut rig, 5, "unminimize");
    veq!(focus_of(&rig), 5, "nothing held the keyboard");
}

#[test]
fn a_raise_and_a_lower_request_move_the_window_in_the_stack() {
    let mut rig = Rig::scratch_policy(3);
    let _state = started_state(&rig);
    request(&mut rig, 3, "raise");
    veq!(order(&rig, &[3, 4, 5]), [4, 5, 3]);
    request(&mut rig, 5, "lower");
    veq!(order(&rig, &[3, 4, 5]), [5, 4, 3]);
}

#[test]
fn a_close_request_asks_the_window_to_close() {
    let mut rig = Rig::scratch_policy(1);
    let _state = started_state(&rig);
    request(&mut rig, 3, "close");
    assert!(
        rig.comp
            .calls()
            .iter()
            .any(|(node, name)| *node == 3 && name == "close")
    );
}

/// A click on a window's own titlebar (`gtk_shell1`) arrives as a request; the stock answer is the action `window_state` names for
/// it, which a plugin sets (the bundled `window-state` plugin from its block).
#[test]
fn a_click_on_a_windows_own_titlebar_does_what_window_state_says() {
    let mut rig = Rig::scratch_policy(3);
    let state = started_state(&rig);
    request(&mut rig, 3, "titlebar_double_click");
    veq!(
        rig.comp.flag(3, "maximised"),
        Some(true),
        "the stock double click maximises"
    );
    request(&mut rig, 3, "titlebar_double_click");
    veq!(rig.comp.flag(3, "maximised"), Some(false), "and takes it back");
    request(&mut rig, 5, "titlebar_middle_click");
    veq!(order(&rig, &[3, 4, 5])[0], 5, "the stock middle click lowers");
    // `titlebar_action` counts from 1: minimize is 4 and none is 7.
    state.set("titlebar_middle_click", en(4));
    request(&mut rig, 4, "titlebar_middle_click");
    veq!(rig.comp.flag(4, "minimised"), Some(true));
    state.set("titlebar_double_click", en(7));
    request(&mut rig, 3, "titlebar_double_click");
    veq!(rig.comp.flag(3, "maximised"), Some(false), "`none` does nothing");
    veq!(state.get("titlebar_middle_click"), en(4), "the setting reads back");
    // The stock right click asks the compositor for the window's menu, which every plugin then hears as the `menu` request.
    request(&mut rig, 5, "titlebar_right_click");
    assert!(
        rig.comp
            .calls()
            .iter()
            .any(|(node, name)| *node == 5 && name == "show_menu"),
        "the stock right click asks for the window menu"
    );
}

#[test]
fn the_first_listener_that_handles_a_request_answers_it_and_the_stock_answer_does_not_run() {
    let mut rig = Rig::scratch_policy(2);
    let state = started_state(&rig);
    let heard: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let api = rig.api;
    let listener = |label: &'static str, takes: bool, heard: Rc<RefCell<Vec<String>>>| {
        rig.implement("request_listener", &["on_request"], move |_, args| {
            let Val::Object { class, obj } = &args[0] else {
                panic!("a request");
            };
            let request = W {
                api,
                class: *class,
                obj: *obj,
            };
            veq!(request.get("client"), t("3"));
            heard.borrow_mut().push(label.to_owned());
            if takes {
                request.call("handle", &[]);
                veq!(request.get("handled"), b(true));
            }
            Ok(Val::None)
        })
    };
    let first = listener("all-a", true, Rc::clone(&heard));
    let second = listener("all-b", true, Rc::clone(&heard));
    let own = listener("window-3", false, Rc::clone(&heard));
    state.call("add_listener", &[first.clone(), none()]);
    state.call("add_listener", &[second.clone(), none()]);
    state.call("add_listener", &[own, rig.client(3)]);
    request(&mut rig, 3, "maximize");
    veq!(
        *heard.borrow(),
        ["window-3", "all-a"],
        "a window's own listeners come first, and the first that handles it answers"
    );
    veq!(
        rig.comp.flag(3, "maximised"),
        None::<bool>,
        "the stock answer did not run"
    );
    state.call("remove_listener", &[first]);
    heard.borrow_mut().clear();
    request(&mut rig, 3, "maximize");
    veq!(*heard.borrow(), ["window-3", "all-b"]);
}

#[test]
fn a_move_request_drags_the_window_with_the_pointer_until_a_button_edge() {
    let mut rig = Rig::scratch_policy(1);
    let state = started_state(&rig);
    set(&mut rig, 3, "x", MirrorValue::Double(100.0));
    set(&mut rig, 3, "y", MirrorValue::Double(100.0));
    rig.comp.set_pointer(SEAT, 150.0, 150.0);
    rig.settle();
    veq!(state.call("begin_move", &[rig.client(3)]), b(true));
    veq!(state.get("dragging"), b(true));
    rig.comp.set_pointer(SEAT, 250.0, 200.0);
    rig.advance(20);
    veq!(rect_of(&rig, 3).0, 200.0);
    veq!(rect_of(&rig, 3).1, 150.0);
    edge(&mut rig, 3, "release");
    veq!(state.get("dragging"), b(false));
    rig.comp.set_pointer(SEAT, 400.0, 400.0);
    rig.advance(20);
    veq!(rect_of(&rig, 3).0, 200.0, "the drag has ended");
}

#[test]
fn a_move_request_drag_writes_the_window_in_the_turn_that_hears_the_pointer() {
    // GTK4 moved by its own titlebar trailed the pointer by 2.4 frames: the drag wrote the window's place on a toolkit turn after the
    // one that heard the pointer, so the compositor drew the move a frame late. The turn that hears the pointer now writes it.
    let mut rig = Rig::scratch_policy(1);
    let state = started_state(&rig);
    set(&mut rig, 3, "x", MirrorValue::Double(100.0));
    set(&mut rig, 3, "y", MirrorValue::Double(100.0));
    rig.comp.set_pointer(SEAT, 150.0, 150.0);
    rig.settle();
    veq!(state.call("begin_move", &[rig.client(3)]), b(true));
    rig.settle();
    rig.comp.set_pointer(SEAT, 250.0, 200.0);
    rig.dispatch();
    veq!((rect_of(&rig, 3).0, rect_of(&rig, 3).1), (200.0, 150.0));
    rig.comp.set_pointer(SEAT, 260.0, 230.0);
    rig.dispatch();
    veq!((rect_of(&rig, 3).0, rect_of(&rig, 3).1), (210.0, 180.0));
}

#[test]
fn a_move_request_a_press_holds_the_pointer_for_drags_the_window_the_pointers_whole_way_from_the_press() {
    // GTK asks for the move only once the pointer has left its drag threshold: a drag from where the pointer was then left GTK4 10 px
    // behind the pointer for the whole move (2026-12-05 smoothness run, `gte move`: 10 px "overshoot" on the way back, lag 2.2
    // frames out). The request names the press, and the window keeps the point pressed under the pointer.
    let mut rig = Rig::scratch_policy(1);
    let state = started_state(&rig);
    set(&mut rig, 3, "x", MirrorValue::Double(100.0));
    set(&mut rig, 3, "y", MirrorValue::Double(100.0));
    // Pressed at (150, 150); the pointer is 10 px on when the client asks.
    rig.comp.set_pointer(SEAT, 160.0, 150.0);
    rig.settle();
    rig.comp.drag_request(3, "move", "", 150.0, 150.0, LEFT);
    rig.settle();
    veq!(state.get("dragging"), b(true));
    rig.comp.set_pointer(SEAT, 250.0, 200.0);
    rig.dispatch();
    veq!((rect_of(&rig, 3).0, rect_of(&rig, 3).1), (200.0, 150.0));
    // A request with no press still starts from where the pointer is.
    edge(&mut rig, 3, "release");
    veq!(state.get("dragging"), b(false));
    request(&mut rig, 3, "move");
    rig.comp.set_pointer(SEAT, 260.0, 230.0);
    rig.dispatch();
    veq!((rect_of(&rig, 3).0, rect_of(&rig, 3).1), (210.0, 180.0));
}

#[test]
fn a_second_move_request_for_the_same_press_keeps_the_drag_it_started() {
    // GTK4 sends `xdg_toplevel.move` twice for one press (WAYLAND_DEBUG, gnome-text-editor 2026-12-05). Starting the drag again from
    // the press moved the window the way it had already gone a second time: 10 px ahead of the pointer at the 125 Hz drag, and the
    // titlebar drags of the measurement run landed off target.
    let mut rig = Rig::scratch_policy(1);
    let state = started_state(&rig);
    set(&mut rig, 3, "x", MirrorValue::Double(100.0));
    set(&mut rig, 3, "y", MirrorValue::Double(100.0));
    rig.comp.set_pointer(SEAT, 160.0, 150.0);
    rig.settle();
    rig.comp.drag_request(3, "move", "", 150.0, 150.0, LEFT);
    rig.settle();
    rig.comp.set_pointer(SEAT, 190.0, 150.0);
    rig.dispatch();
    veq!((rect_of(&rig, 3).0, rect_of(&rig, 3).1), (140.0, 100.0));
    rig.comp.drag_request(3, "move", "", 150.0, 150.0, LEFT);
    rig.settle();
    veq!(state.get("dragging"), b(true));
    rig.comp.set_pointer(SEAT, 150.0, 150.0);
    rig.dispatch();
    veq!((rect_of(&rig, 3).0, rect_of(&rig, 3).1), (100.0, 100.0));
}

#[test]
fn only_a_move_a_held_press_backs_takes_a_maximised_window_and_a_fullscreen_one_is_left_alone() {
    // A client that draws its own title bar asks to move its maximised window when it is dragged by it, naming the press (#781): the
    // window goes back to the size it floated at, under the pointer at the same share of its width, and the drag starts. A move with no
    // press behind it (a request with no button held, or a plugin's `begin_move`) and a resize leave a maximised window alone, and a
    // fullscreen window is not moved or resized at all.
    let mut rig = Rig::scratch_policy(1);
    let state = started_state(&rig);
    let floating = rect_of(&rig, 3);
    rig.comp.set_pointer(SEAT, 50.0, 50.0);
    rig.settle();
    request(&mut rig, 3, "maximize");
    let filled = rect_of(&rig, 3);
    veq!(rig.comp.flag(3, "maximised"), Some(true));

    request(&mut rig, 3, "move");
    veq!(state.get("dragging"), b(false), "a move with no button held is refused");
    veq!(
        state.call("begin_move", &[rig.client(3)]),
        b(false),
        "and so is a plugin's"
    );
    request(&mut rig, 3, "resize");
    veq!(state.call("begin_resize", &[rig.client(3)]), b(false));
    veq!(state.get("dragging"), b(false), "a resize is refused");
    veq!(rig.comp.flag(3, "maximised"), Some(true));
    veq!(rect_of(&rig, 3), filled);

    // Pressed at (50, 50); the pointer is 10 px on when the client asks.
    rig.comp.set_pointer(SEAT, 60.0, 50.0);
    rig.settle();
    rig.comp.drag_request(3, "move", "", 50.0, 50.0, LEFT);
    rig.settle();
    veq!(rig.comp.flag(3, "maximised"), Some(false));
    veq!(state.get("dragging"), b(true));
    let share = (50.0 - filled.0) / filled.2;
    let x = (50.0 - share * floating.2).round();
    rig.dispatch();
    veq!(rect_of(&rig, 3), (x + 10.0, filled.1, floating.2, floating.3));
    edge(&mut rig, 3, "release");
    veq!(state.get("dragging"), b(false));

    request(&mut rig, 3, "fullscreen");
    veq!(rig.comp.flag(3, "fullscreen"), Some(true));
    rig.comp.drag_request(3, "move", "", 60.0, 50.0, LEFT);
    rig.settle();
    request(&mut rig, 3, "resize");
    veq!(state.get("dragging"), b(false), "a fullscreen window is not dragged");
    veq!(state.call("begin_move", &[rig.client(3)]), b(false));
    veq!(state.call("begin_resize", &[rig.client(3)]), b(false));
    veq!(rig.comp.flag(3, "fullscreen"), Some(true));
}

#[test]
fn a_resize_request_takes_the_corner_the_pointer_is_near() {
    let mut rig = Rig::scratch_policy(1);
    let state = started_state(&rig);
    // The window is at (10, 20) and 300 by 200: its bottom right corner is (310, 220).
    rig.comp.set_pointer(SEAT, 308.0, 218.0);
    rig.settle();
    veq!(state.call("begin_resize", &[rig.client(3)]), b(true));
    rig.comp.set_pointer(SEAT, 358.0, 238.0);
    rig.advance(20);
    let (x, y, w, h) = rect_of(&rig, 3);
    veq!((x, y, w, h), (10.0, 20.0, 350.0, 220.0));
}

/// The place of `right` in `resize_edge`.
const RIGHT_EDGE: u32 = 4;

#[test]
fn a_resize_request_that_names_an_edge_resizes_from_that_edge_wherever_the_press_is() {
    // The window is at (10, 20) and 300 by 200. The press is 10 px inside its left side, which the press alone would pick, and the
    // window named its right side: the right side follows the pointer and the left side stays.
    let mut rig = Rig::scratch_policy(1);
    let _state = started_state(&rig);
    rig.comp.set_pointer(SEAT, 30.0, 120.0);
    rig.settle();
    rig.comp.drag_request(3, "resize", "right", 20.0, 120.0, LEFT);
    rig.settle();
    rig.comp.set_pointer(SEAT, 70.0, 140.0);
    rig.advance(20);
    veq!(rect_of(&rig, 3), (10.0, 20.0, 350.0, 200.0));
}

#[test]
fn a_resize_request_that_names_no_edge_resizes_from_the_side_the_press_is_nearest() {
    let mut rig = Rig::scratch_policy(1);
    let _state = started_state(&rig);
    rig.comp.set_pointer(SEAT, 30.0, 120.0);
    rig.settle();
    rig.comp.drag_request(3, "resize", "", 20.0, 120.0, LEFT);
    rig.settle();
    rig.comp.set_pointer(SEAT, 70.0, 140.0);
    rig.advance(20);
    veq!(rect_of(&rig, 3), (60.0, 20.0, 250.0, 200.0));
}

#[test]
fn a_request_listener_reads_the_edge_a_resize_request_names_and_its_answer_resizes_from_it() {
    // A listener hears the edge, and one that hands the request back to the stock answer (`window_state.answer`) gets the drag from
    // that edge too. A request that names no edge, and every other kind, reads none.
    let mut rig = Rig::scratch_policy(1);
    let state = started_state(&rig);
    let heard: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let api = rig.api;
    let answering = state;
    let client = rig.client(3);
    let listener = {
        let heard = Rc::clone(&heard);
        rig.implement("request_listener", &["on_request"], move |_, args| {
            let Val::Object { class, obj } = &args[0] else {
                panic!("a request");
            };
            let request = W {
                api,
                class: *class,
                obj: *obj,
            };
            heard.borrow_mut().push(format!("{:?}", request.get("edge")));
            request.call("handle", &[]);
            answering.call("answer", &[client.clone(), request.get("kind")]);
            Ok(Val::None)
        })
    };
    state.call("add_listener", &[listener, none()]);
    rig.comp.set_pointer(SEAT, 30.0, 120.0);
    rig.settle();
    rig.comp.drag_request(3, "resize", "right", 20.0, 120.0, LEFT);
    rig.settle();
    rig.comp.set_pointer(SEAT, 70.0, 140.0);
    rig.advance(20);
    veq!(
        rect_of(&rig, 3),
        (10.0, 20.0, 350.0, 200.0),
        "the stock answer resizes from the edge"
    );
    edge(&mut rig, 3, "release");
    rig.comp.drag_request(3, "resize", "", 20.0, 120.0, LEFT);
    rig.settle();
    edge(&mut rig, 3, "release");
    request(&mut rig, 3, "raise");
    veq!(
        *heard.borrow(),
        [
            format!("{:?}", en(RIGHT_EDGE)),
            format!("{:?}", Val::None),
            format!("{:?}", Val::None)
        ]
    );
}

#[test]
fn the_rectangles_a_window_returns_to_are_the_services_to_keep_across_a_reload() {
    let mut rig = Rig::scratch_policy(1);
    let state = started_state(&rig);
    request(&mut rig, 3, "maximize");
    let kept = state.call("kept", &[rig.client(3)]);
    let Val::Record { fields, .. } = &kept else {
        panic!("{kept:?}");
    };
    assert_ne!(
        format!("{:?}", fields[0]),
        format!("{:?}", Val::None),
        "the floating rectangle is kept"
    );
    veq!(fields[1], Val::None);
    state.call("keep", &[rig.client(3), record(vec![none(), rect(1.0, 2.0, 3.0, 4.0)])]);
    let again = state.call("kept", &[rig.client(3)]);
    let Val::Record { fields, .. } = &again else {
        panic!("{again:?}");
    };
    veq!(fields[1], rect(1.0, 2.0, 3.0, 4.0));
}

#[test]
fn an_activate_request_brings_a_minimised_window_back_focused_and_raised() {
    let mut rig = Rig::scratch_policy(2);
    let list = rig.make("workspaces", &[]);
    let main = rig.make("workspace", &[("id", t("main"))]);
    list.call("add", &[main.val()]);
    rig.settle();
    let _state = started_state(&rig);
    request(&mut rig, 3, "minimize");
    request(&mut rig, 3, "activate");
    veq!(rig.comp.flag(3, "minimised"), Some(false));
    veq!(focus_of(&rig), 3);
    veq!(order(&rig, &[3, 4]), [4, 3]);
}

// ---- the keyboard move and resize ---------------------------------------------------------------------------------------------------------

fn floating_world() -> (Rig, W) {
    let rig = Rig::scratch_policy(1);
    let list = rig.make("workspaces", &[]);
    let main = rig.make("workspace", &[("id", t("main"))]);
    list.call("add", &[main.val()]);
    let reposition = rig.make("repositioning", &[]);
    reposition.call("start", &[]);
    let mut rig = rig;
    rig.settle();
    (rig, reposition)
}

/// A key pressed while `grab` runs: it reaches the node the seat's focus names, which is the node the mode gave the keyboard to. The grab
/// itself is a plain object with no node of its own.
fn key(rig: &mut Rig, grab: &W, name: &str) {
    // What the mode sent lands first: the grab's node and the seat's focus on it.
    rig.settle();
    let seat = rig.comp.ids_of_class("seat")[0];
    let Some(MirrorValue::Node(held)) = rig.comp.value(seat, "focus") else {
        panic!("the seat's focus names no node while the grab runs");
    };
    assert_ne!(held, 3, "the grab holds the keyboard, not the window");
    assert!(
        matches!(grab.get("client"), Val::Text(_)),
        "the grab is readable while it runs"
    );
    rig.comp.key(held, name, "", true);
    rig.settle();
}

#[test]
fn the_arrow_keys_move_the_window_by_a_step_and_return_keeps_the_place() {
    let (mut rig, mode) = floating_world();
    let start = rect_of(&rig, 3);
    veq!(mode.call("begin", &[rig.client(3), en(1)]), b(true));
    let grab = match mode.get("grab") {
        Val::Object { class, obj } => W {
            api: mode.api,
            class,
            obj,
        },
        other => panic!("{other:?}"),
    };
    veq!(mode.get("current"), t("3"));
    key(&mut rig, &grab, "Right");
    key(&mut rig, &grab, "Down");
    key(&mut rig, &grab, "Down");
    veq!(rect_of(&rig, 3), (start.0 + 16.0, start.1 + 32.0, start.2, start.3));
    key(&mut rig, &grab, "Return");
    veq!(mode.get("current"), Val::None);
    veq!(rect_of(&rig, 3), (start.0 + 16.0, start.1 + 32.0, start.2, start.3));
    veq!(focus_of(&rig), 3, "the window has the keyboard back");
}

#[test]
fn escape_puts_the_window_back() {
    let (mut rig, mode) = floating_world();
    let start = rect_of(&rig, 3);
    mode.call("begin", &[rig.client(3), en(1)]);
    let grab = match mode.get("grab") {
        Val::Object { class, obj } => W {
            api: mode.api,
            class,
            obj,
        },
        other => panic!("{other:?}"),
    };
    key(&mut rig, &grab, "Left");
    key(&mut rig, &grab, "Escape");
    veq!(rect_of(&rig, 3), start);
}

#[test]
fn the_arrow_keys_grow_and_shrink_a_window_in_resize_mode_down_to_the_least_size() {
    let (mut rig, mode) = floating_world();
    mode.call("begin", &[rig.client(3), en(2)]);
    let grab = match mode.get("grab") {
        Val::Object { class, obj } => W {
            api: mode.api,
            class,
            obj,
        },
        other => panic!("{other:?}"),
    };
    key(&mut rig, &grab, "Right");
    veq!(rect_of(&rig, 3).2, 316.0);
    for _ in 0..20 {
        key(&mut rig, &grab, "Left");
        key(&mut rig, &grab, "Up");
    }
    veq!((rect_of(&rig, 3).2, rect_of(&rig, 3).3), (120.0, 80.0));
    key(&mut rig, &grab, "space");
    veq!(mode.get("current"), Val::None);
}

#[test]
fn the_mode_refuses_a_maximised_window_and_the_closing_of_its_window_puts_it_back() {
    let (mut rig, mode) = floating_world();
    set(&mut rig, 3, "maximised", MirrorValue::Bool(true));
    veq!(
        mode.call("begin", &[rig.client(3), en(1)]),
        b(false),
        "a maximised window is refused"
    );
    set(&mut rig, 3, "maximised", MirrorValue::Bool(false));
    veq!(mode.call("begin", &[rig.client(3), en(1)]), b(true));
    rig.external_destroy(3);
    rig.settle();
    rig.advance(20);
    veq!(mode.get("current"), Val::None, "the window went");
}

#[test]
fn a_window_a_mode_unsnapped_is_snapped_again_when_the_mode_is_cancelled() {
    let (mut rig, mode) = floating_world();
    rig.make("window_state", &[]).set("edge_tiling", b(true));
    rig.settle();
    let state = match rig.function("client_state", "of", &[rig.client(3)]) {
        Val::Object { class, obj } => W {
            api: rig.api,
            class,
            obj,
        },
        other => panic!("{other:?}"),
    };
    let floating = rect_of(&rig, 3);
    veq!(
        state.call("snap_to", &[en(1), rect(0.0, 0.0, 1000.0, 800.0), b(true)]),
        b(true)
    );
    rig.settle();
    let snapped = rect_of(&rig, 3);
    veq!(snapped.2, 500.0);
    mode.call("begin", &[rig.client(3), en(1)]);
    rig.settle();
    veq!(rect_of(&rig, 3), floating, "the mode unsnaps first");
    let grab = match mode.get("grab") {
        Val::Object { class, obj } => W {
            api: mode.api,
            class,
            obj,
        },
        other => panic!("{other:?}"),
    };
    key(&mut rig, &grab, "Escape");
    veq!(rect_of(&rig, 3), snapped);
    assert_ne!(
        format!("{:?}", state.get("snap")),
        format!("{:?}", Val::None),
        "the snap is back"
    );
}

/// A client state of window 3, for the tests that snap it.
fn client_state_of_3(rig: &Rig) -> W {
    match rig.function("client_state", "of", &[rig.client(3)]) {
        Val::Object { class, obj } => W {
            api: rig.api,
            class,
            obj,
        },
        other => panic!("{other:?}"),
    }
}

#[test]
fn with_reduced_motion_a_snap_and_the_way_out_of_it_land_at_once_and_otherwise_play_for_the_duration() {
    let (mut rig, _mode) = floating_world();
    let wm = rig.make("window_state", &[]);
    wm.set("edge_tiling", b(true));
    wm.set("maximise_motion", b(true));
    wm.set("maximise_duration", d(400.0));
    rig.settle();
    let state = client_state_of_3(&rig);
    let floating = rect_of(&rig, 3);
    veq!(
        state.call("snap_to", &[en(1), rect(0.0, 0.0, 1000.0, 800.0), b(true)]),
        b(true)
    );
    rig.settle();
    let snapped = timed(&rig, 3, "width");
    veq!(snapped.to, 500.0);
    assert!(
        (snapped.seconds - 0.4).abs() < 1e-9,
        "a snap plays for the duration: {} s",
        snapped.seconds
    );
    veq!(state.call("unsnap", &[]), b(true));
    rig.settle();
    set(&mut rig, SEAT, "reduced_motion", MirrorValue::Bool(true));
    veq!(
        state.call("snap_to", &[en(1), rect(0.0, 0.0, 1000.0, 800.0), b(true)]),
        b(true)
    );
    rig.settle();
    let landed = timed(&rig, 3, "width");
    veq!(landed.to, 500.0);
    assert!(
        landed.seconds <= LANDING,
        "under reduced motion a snap lands at once, not over {} s",
        landed.seconds
    );
    veq!(state.call("unsnap", &[]), b(true));
    rig.settle();
    let out = timed(&rig, 3, "width");
    veq!(out.to, floating.2);
    assert!(
        out.seconds <= LANDING,
        "and so does the way out of it, not over {} s",
        out.seconds
    );
}

// ---- snap -----------------------------------------------------------------------------------------------------------------------------------

#[test]
fn a_pointer_near_an_edge_names_the_zone_and_a_zone_names_a_rectangle() {
    let rig = Rig::scratch_policy(0);
    let area = rect(0.0, 32.0, 1920.0, 1048.0);
    let zone = |x: f64, y: f64, margin: Option<f64>| {
        let mut args = vec![d(x), d(y), area.clone()];
        if let Some(margin) = margin {
            args.push(d(margin));
        }
        match rig.function("snap", "edge_zone", &args) {
            Val::Record { fields, .. } => format!("{:?}", fields[0]),
            Val::None => "none".to_owned(),
            other => panic!("{other:?}"),
        }
    };
    let (left, right, top) = (format!("{:?}", en(1)), format!("{:?}", en(2)), format!("{:?}", en(3)));
    veq!(zone(2.0, 500.0, None), left);
    veq!(zone(1917.0, 500.0, None), right);
    veq!(zone(900.0, 33.0, None), top);
    veq!(zone(960.0, 500.0, None), "none");
    veq!(zone(1.0, 33.0, None), left, "left wins over top at a corner");
    veq!(zone(1919.0, 33.0, None), right);
    veq!(zone(6.0, 500.0, None), "none");
    veq!(zone(6.0, 500.0, Some(6.0)), left);
    let tile = |zone: u32, area: Val| match rig.function("snap", "tile_rect", &[en(zone), area]) {
        Val::Record { fields, .. } => fields
            .iter()
            .map(|field| match field {
                Val::Double(number) => format!("{number}"),
                other => panic!("{other:?}"),
            })
            .collect::<Vec<_>>()
            .join(","),
        other => panic!("{other:?}"),
    };
    veq!(tile(1, area.clone()), "0,32,960,1048");
    veq!(tile(2, area.clone()), "960,32,960,1048");
    veq!(tile(3, area), "0,32,1920,1048");
    veq!(tile(2, rect(0.0, 0.0, 101.0, 50.0)), "50,0,51,50");
}

/// What a signal tells, as it arrives: each telling is its fields.
fn hear(rig: &Rig, object: &W, signal: &str) -> Rc<RefCell<Vec<Vec<Val>>>> {
    let heard = Rc::new(RefCell::new(Vec::new()));
    let kept = Rc::clone(&heard);
    let member = rig
        .api
        .member(object.class, abi::MEMBER_SIGNAL, signal)
        .expect("a signal");
    rig.api
        .listen(object.obj, member, move |_, args| {
            kept.borrow_mut().push(args.to_vec());
            Ok(Val::None)
        })
        .expect("a listener");
    heard
}

/// The pointer's place and the flag a `move_*` signal told: its fields after the window.
fn told(heard: &Rc<RefCell<Vec<Vec<Val>>>>) -> Vec<String> {
    heard
        .borrow()
        .iter()
        .map(|args| {
            args[1..]
                .iter()
                .map(|value| match value {
                    Val::Double(number) => format!("{number:?}"),
                    Val::Bool(flag) => flag.to_string(),
                    other => format!("{other:?}"),
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

#[test]
fn a_move_tells_every_plugin_that_holds_window_state_where_the_pointer_is_until_it_is_dropped() {
    let mut rig = Rig::scratch_policy(1);
    // The state is made but never started: the signals are told whether or not a plugin answers the requests.
    let state = rig.make("window_state", &[]);
    let started = hear(&rig, &state, "move_started");
    let updated = hear(&rig, &state, "move_updated");
    let ended = hear(&rig, &state, "move_ended");
    let mover = started_state(&rig);
    set(&mut rig, 3, "x", MirrorValue::Double(100.0));
    set(&mut rig, 3, "y", MirrorValue::Double(100.0));
    rig.comp.set_pointer(SEAT, 150.0, 150.0);
    rig.settle();
    veq!(mover.call("begin_move", &[rig.client(3)]), b(true));
    rig.settle();
    rig.comp.set_pointer(SEAT, 250.0, 200.0);
    rig.advance(20);
    rig.comp.set_pointer(SEAT, 260.0, 230.0);
    rig.advance(20);
    assert!(ended.borrow().is_empty(), "the drag still runs");
    edge(&mut rig, 3, "release");
    veq!(told(&started), ["150.0 150.0"]);
    assert!(
        told(&updated).contains(&"260.0 230.0".to_owned()),
        "the last place of the pointer is told: {:?}",
        told(&updated)
    );
    veq!(told(&ended), ["260.0 230.0 true"]);
}

/// The `snap_region` of the right half of a 1000 by 800 area, drawn in by 8 pixels on every side.
fn right_half() -> Val {
    record(vec![d(0.5), d(0.0), d(0.5), d(1.0), d(8.0), d(8.0), d(8.0), d(8.0)])
}

#[test]
fn a_snap_to_a_region_tiles_to_its_share_less_its_room_and_remembers_the_region() {
    let mut rig = Rig::scratch_policy(1);
    rig.make("window_state", &[]).set("edge_tiling", b(true));
    let state = client_state(&rig, 3);
    let before = rect_of(&rig, 3);
    veq!(
        state.call(
            "snap_to_region",
            &[right_half(), rect(0.0, 0.0, 1000.0, 800.0), b(true)]
        ),
        b(true)
    );
    rig.settle();
    veq!(rect_of(&rig, 3), (508.0, 8.0, 484.0, 784.0));
    match state.get("snap") {
        Val::Record { fields, .. } => {
            veq!(fields[0], en(10));
            assert!(
                matches!(fields[2], Val::Record { .. }),
                "the snap holds its region: {:?}",
                fields[2]
            );
        }
        other => panic!("{other:?}"),
    }
    veq!(state.call("unsnap", &[]), b(true));
    rig.settle();
    veq!(rect_of(&rig, 3), before, "unsnapping gives the floating rectangle back");
}

#[test]
fn a_region_that_leaves_its_area_is_refused() {
    let rig = Rig::scratch_policy(1);
    let state = client_state(&rig, 3);
    let wide = record(vec![d(0.5), d(0.0), d(0.75), d(1.0), d(0.0), d(0.0), d(0.0), d(0.0)]);
    assert!(
        state
            .try_call("snap_to_region", &[wide, rect(0.0, 0.0, 1000.0, 800.0), b(true)])
            .is_err()
    );
    let empty = record(vec![d(0.0), d(0.0), d(0.0), d(1.0), d(0.0), d(0.0), d(0.0), d(0.0)]);
    assert!(
        state
            .try_call("snap_to_region", &[empty, rect(0.0, 0.0, 1000.0, 800.0), b(true)])
            .is_err()
    );
}

#[test]
fn a_snap_is_a_timed_write_of_its_tile_when_the_motion_is_on_and_a_plain_one_when_it_is_off() {
    // The compositor draws a motion from the rectangle it shows to the one it is written, so the tree holds the tile at once and a
    // snap is told apart by what was sent: a timed write of the four sides, or a plain one.
    let mut rig = Rig::scratch_policy(1);
    let window = rig.make("window_state", &[]);
    window.set("edge_tiling", b(true));
    window.set("maximise_motion", b(true));
    window.set("maximise_duration", d(1000.0));
    let state = client_state(&rig, 3);
    let area = || rect(0.0, 0.0, 1000.0, 800.0);
    let timed = |rig: &Rig| rig.comp.timed_sets();

    let before = timed(&rig);
    veq!(state.call("snap_to_region", &[right_half(), area(), b(true)]), b(true));
    rig.settle();
    veq!(
        rect_of(&rig, 3),
        (508.0, 8.0, 484.0, 784.0),
        "the tree holds the tile at once"
    );
    assert!(timed(&rig) > before, "a snap to a region is written over the motion");
    assert_ne!(
        format!("{:?}", state.get("snap")),
        format!("{:?}", Val::None),
        "the snap is recorded when the motion starts"
    );

    // A snap to a zone and the way back out of the snap play the same motion.
    let before = timed(&rig);
    veq!(state.call("unsnap", &[]), b(true));
    rig.settle();
    assert!(timed(&rig) > before, "unsnapping is written over the motion");
    let before = timed(&rig);
    veq!(state.call("snap_to", &[en(1), area(), b(true)]), b(true));
    rig.settle();
    veq!(rect_of(&rig, 3), (0.0, 0.0, 500.0, 800.0));
    assert!(timed(&rig) > before, "a snap to a zone is written over the motion");

    // With the motion off the same snaps are plain writes.
    window.set("maximise_motion", b(false));
    let before = timed(&rig);
    veq!(state.call("unsnap", &[]), b(true));
    veq!(state.call("snap_to_region", &[right_half(), area(), b(true)]), b(true));
    rig.settle();
    veq!(rect_of(&rig, 3), (508.0, 8.0, 484.0, 784.0));
    assert_eq!(timed(&rig), before, "with the motion off a snap is not timed");
}

// ---- gestures -------------------------------------------------------------------------------------------------------------------------------

#[test]
fn a_swipe_has_a_way_by_its_longer_axis_once_it_has_gone_the_threshold() {
    let rig = Rig::scratch_policy(0);
    let way = |dx: f64, dy: f64, threshold: Option<f64>| {
        let mut args = vec![d(dx), d(dy)];
        if let Some(threshold) = threshold {
            args.push(d(threshold));
        }
        match rig.function("gestures", "direction", &args) {
            Val::Record { fields, .. } => match fields[0] {
                Val::Enum { value, .. } => value,
                ref other => panic!("{other:?}"),
            },
            Val::None => 0,
            other => panic!("{other:?}"),
        }
    };
    veq!(way(-60.0, 10.0, None), 1, "left");
    veq!(way(60.0, 10.0, None), 2, "right");
    veq!(way(5.0, -60.0, None), 3, "up");
    veq!(way(5.0, 60.0, None), 4, "down");
    veq!(way(40.0, 10.0, None), 0, "less than the threshold");
    veq!(way(40.0, 10.0, Some(30.0)), 2);
    veq!(way(50.0, -50.0, None), 2, "a tie goes to the horizontal axis");
}

#[test]
fn an_unknown_action_name_is_refused() {
    let rig = Rig::scratch_policy(0);
    let gestures = rig.make("gestures", &[]);
    assert!(gestures.try_call("run", &[t("window.fly")]).is_err());
    let swipe = rig.make("swipe_action_binding", &[]);
    assert!(swipe.try_call("set_action", &[en(1), t("window.fly")]).is_err());
    assert!(swipe.try_call("set_action", &[en(1), t("workspace.next")]).is_ok());
}

/// A swipe of `fingers` over `steps` (the touchpad units the centre of the fingers has gone at each update), then its end.
fn swipe(rig: &mut Rig, claim: i64, fingers: i64, steps: &[(f64, f64)], end: &str) {
    rig.comp.gesture(claim, "swipe", fingers, "begin", (0.0, 0.0), 1.0, 0.0);
    rig.settle();
    for (dx, dy) in steps {
        rig.comp
            .gesture(claim, "swipe", fingers, "update", (*dx, *dy), 1.0, 0.0);
        rig.settle();
    }
    let at = steps.last().copied().unwrap_or((0.0, 0.0));
    rig.comp.gesture(claim, "swipe", fingers, end, at, 1.0, 0.0);
    rig.settle();
}

fn two_workspaces(rig: &Rig) -> (W, W, W) {
    let list = rig.make("workspaces", &[]);
    let first = rig.make("workspace", &[("id", t("one"))]);
    let second = rig.make("workspace", &[("id", t("two"))]);
    list.call("add", &[first.val()]);
    list.call("add", &[second.val()]);
    (list, first, second)
}

#[test]
fn a_swipe_action_runs_its_function_when_the_swipe_ends_the_way_it_names() {
    let mut rig = Rig::scratch_policy(1);
    let swipe_binding = rig.make("swipe_action_binding", &[("trigger", t("Swipe4"))]);
    let heard: Rc<RefCell<Vec<(f64, f64)>>> = Rc::new(RefCell::new(Vec::new()));
    let note = Rc::clone(&heard);
    swipe_binding.call(
        "set_function",
        &[
            en(1),
            callback(move |args| {
                let Val::Record { fields, .. } = &args[0] else {
                    panic!("an event");
                };
                let (Val::Double(dx), Val::Double(dy)) = (&fields[2], &fields[3]) else {
                    panic!("numbers");
                };
                note.borrow_mut().push((*dx, *dy));
                Ok(Val::None)
            }),
        ],
    );
    swipe_binding.call("install", &[]);
    veq!(swipe_binding.get("installed"), b(true));
    rig.settle();
    let claim = rig.comp.gesture_claim("swipe", 4);
    swipe(&mut rig, claim, 4, &[(-30.0, 2.0), (-80.0, 3.0)], "end");
    veq!(
        *heard.borrow(),
        [(-80.0, 3.0)],
        "the function ran once, at the end, for left"
    );
    swipe(&mut rig, claim, 4, &[(-80.0, 3.0)], "cancel");
    veq!(heard.borrow().len(), 1, "a cancelled swipe runs nothing");
    swipe(&mut rig, claim, 4, &[(10.0, 0.0)], "end");
    veq!(heard.borrow().len(), 1, "a short swipe runs nothing");
    swipe_binding.call("uninstall", &[]);
    veq!(swipe_binding.get("installed"), b(false));
}

#[test]
fn a_swipe_action_named_workspace_next_shows_the_next_workspace() {
    let mut rig = Rig::scratch_policy(0);
    let (_list, first, second) = two_workspaces(&rig);
    rig.settle();
    veq!(first.get("active"), b(true));
    let binding = rig.make("swipe_action_binding", &[("trigger", t("Swipe4"))]);
    binding.call("set_action", &[en(1), t("workspace.next")]);
    binding.call("install", &[]);
    rig.settle();
    let claim = rig.comp.gesture_claim("swipe", 4);
    swipe(&mut rig, claim, 4, &[(-100.0, 0.0)], "end");
    veq!(second.get("active"), b(true));
}

#[test]
fn the_workspace_slide_follows_the_fingers_and_a_long_swipe_shows_the_next_workspace() {
    let mut rig = Rig::scratch_policy(0);
    let (_list, first, second) = two_workspaces(&rig);
    rig.comp.create_window(6, "a", "app");
    rig.settle();
    let slide = rig.make("workspace_slide_binding", &[]);
    slide.call("install", &[]);
    rig.settle();
    let claim = rig.comp.gesture_claim("swipe", 3);
    veq!(first.get("active"), b(true));
    // Fingers moving left bring the next workspace in from the right: half a workspace of travel.
    rig.comp.gesture(claim, "swipe", 3, "begin", (0.0, 0.0), 1.0, 0.0);
    rig.settle();
    rig.comp.gesture(claim, "swipe", 3, "update", (-200.0, 4.0), 1.0, 0.0);
    rig.settle();
    rig.comp.gesture(claim, "swipe", 3, "end", (-200.0, 4.0), 1.0, 0.0);
    rig.settle();
    rig.advance(300);
    veq!(
        second.get("active"),
        b(true),
        "past a quarter of the travel finishes the slide"
    );
}

#[test]
fn a_short_slide_settles_back_and_leaves_the_workspace_shown() {
    let mut rig = Rig::scratch_policy(1);
    let (_list, first, second) = two_workspaces(&rig);
    rig.settle();
    let at = rect_of(&rig, 3).0;
    let slide = rig.make("workspace_slide_binding", &[]);
    slide.call("install", &[]);
    rig.settle();
    let claim = rig.comp.gesture_claim("swipe", 3);
    swipe(&mut rig, claim, 3, &[(-40.0, 0.0)], "end");
    rig.advance(400);
    veq!(first.get("active"), b(true), "a tenth of the travel is not enough");
    veq!(second.get("active"), b(false));
    veq!(rect_of(&rig, 3).0, at, "the window rests where it was");
}

#[test]
fn a_vertical_swipe_is_not_a_slide() {
    let mut rig = Rig::scratch_policy(0);
    let (_list, first, _second) = two_workspaces(&rig);
    rig.settle();
    let slide = rig.make("workspace_slide_binding", &[]);
    slide.call("install", &[]);
    rig.settle();
    let claim = rig.comp.gesture_claim("swipe", 3);
    swipe(&mut rig, claim, 3, &[(-10.0, 300.0)], "end");
    rig.advance(300);
    veq!(first.get("active"), b(true));
}

#[test]
fn a_binding_refuses_a_second_install_and_a_change_while_installed() {
    let mut rig = Rig::scratch_policy(1);
    let binding = rig.make("move_binding", &[]);
    binding.call("install", &[]);
    rig.settle();
    assert!(binding.try_call("install", &[]).is_err());
    assert!(binding.try_set("snap", b(false)).is_err());
    assert!(binding.try_set("trigger", t("Alt+MouseLeft+Drag")).is_err());
    binding.call("uninstall", &[]);
    assert!(binding.try_set("snap", b(false)).is_ok());
    let twin = rig.make("move_binding", &[]);
    binding.call("install", &[]);
    assert!(
        twin.try_call("install", &[]).is_err(),
        "two bindings of one trigger and one priority are refused"
    );
    let _ = &mut rig;
}

// ---- minimise and restore motion ------------------------------------------------------------------------------------------------------

/// A session of one window on the workspace on show, and a state policy with the motion on and a duration of 1000 ms.
fn started_tuck_world() -> (Rig, W) {
    let mut rig = Rig::scratch_policy(1);
    let list = rig.make("workspaces", &[]);
    let main = rig.make("workspace", &[("id", t("main"))]);
    list.call("add", &[main.val()]);
    rig.settle();
    let state = started_state(&rig);
    state.set("maximise_motion", b(true));
    state.set("minimise_duration", d(1000.0));
    (rig, state)
}

/// The pivot a window of `rect` takes to move its middle to the middle of `target`, as the shrink about the pivot reaches it.
fn pivot_toward(rect: (f64, f64, f64, f64), target: [f64; 4]) -> (f64, f64) {
    let scale = |own: f64, size: f64| (own / size).clamp(0.02, 0.95);
    let (sx, sy) = (scale(target[2], rect.2), scale(target[3], rect.3));
    let centre = (
        target[0] + target[2] / 2.0 - rect.0,
        target[1] + target[3] / 2.0 - rect.1,
    );
    (
        (centre.0 - sx * rect.2 / 2.0) / (1.0 - sx) / rect.2,
        (centre.1 - sy * rect.3 / 2.0) / (1.0 - sy) / rect.3,
    )
}

#[test]
fn a_window_minimises_toward_its_target_and_is_minimised_when_the_motion_ends() {
    let (mut rig, _state) = started_tuck_world();
    let rect = rect_of(&rig, 3);
    let target = [900.0, 760.0, 60.0, 40.0];
    set(&mut rig, 3, "minimise_target", MirrorValue::List(target.to_vec()));
    request(&mut rig, 3, "minimize");
    // The tree holds the look at the target from the first write; the compositor draws the way there, from the look on screen.
    veq!(
        rig.comp.flag(3, "minimising"),
        Some(true),
        "the window is on its way to the minimised state"
    );
    rig.advance(500);
    assert_ne!(
        rig.comp.flag(3, "minimised"),
        Some(true),
        "the window is still on its way"
    );
    let opacity = timed(&rig, 3, "opacity");
    veq!(opacity.to, 0.0, "the window fades out");
    assert!(
        (opacity.seconds - 1.0).abs() < 1e-9,
        "the fade takes the minimise duration, {} s",
        opacity.seconds
    );
    let drawn = opacity.drawn(1.0, 500.0);
    assert!(drawn > 0.0 && drawn < 1.0, "the window fades on its way: {drawn}");
    let (pivot_x, pivot_y) = pivot_toward(rect, target);
    assert!(
        (timed(&rig, 3, "pivot_x").to - pivot_x).abs() < 1e-6,
        "the pivot is set for the target's centre"
    );
    assert!((timed(&rig, 3, "pivot_y").to - pivot_y).abs() < 1e-6);
    rig.advance(700);
    veq!(
        rig.comp.flag(3, "minimised"),
        Some(true),
        "minimised when the motion ends"
    );
    veq!(rig.comp.flag(3, "minimising"), Some(false));
    veq!(rig.comp.number(3, "opacity"), 1.0, "the window has its own look back");
    veq!(rect_of(&rig, 3), rect, "the window's rectangle never moved");
}

#[test]
fn a_window_without_a_target_minimises_toward_the_bottom_centre_of_its_output() {
    let (mut rig, _state) = started_tuck_world();
    let rect = rect_of(&rig, 3);
    request(&mut rig, 3, "minimize");
    rig.advance(300);
    let (pivot_x, pivot_y) = pivot_toward(rect, [500.0, 800.0, 0.0, 0.0]);
    assert!((timed(&rig, 3, "pivot_x").to - pivot_x).abs() < 1e-6);
    assert!((timed(&rig, 3, "pivot_y").to - pivot_y).abs() < 1e-6);
    rig.advance(1000);
    veq!(rig.comp.flag(3, "minimised"), Some(true));
}

#[test]
fn a_restored_window_grows_from_its_target_and_is_shown_at_once() {
    let (mut rig, _state) = started_tuck_world();
    request(&mut rig, 3, "minimize");
    rig.advance(1200);
    veq!(rig.comp.flag(3, "minimised"), Some(true));
    request(&mut rig, 3, "unminimize");
    veq!(
        rig.comp.flag(3, "minimised"),
        Some(false),
        "a restore shows the window in its first write"
    );
    // The window comes back at its target's look, and the compositor draws it growing from there.
    let opacity = timed(&rig, 3, "opacity");
    veq!(opacity.to, 1.0, "the window fades in to its own look");
    assert!(
        (opacity.seconds - 1.0).abs() < 1e-9,
        "the fade takes the minimise duration, {} s",
        opacity.seconds
    );
    rig.advance(500);
    let drawn = opacity.drawn(0.0, 500.0);
    assert!(
        drawn > 0.0 && drawn < 1.0,
        "the window fades in on its way back: {drawn}"
    );
    rig.advance(700);
    veq!(rig.comp.number(3, "opacity"), 1.0);
    veq!(rig.comp.flag(3, "minimising"), Some(false));
}

#[test]
fn minimise_and_restore_are_instant_under_reduced_motion() {
    let (mut rig, _state) = started_tuck_world();
    set(&mut rig, SEAT, "reduced_motion", MirrorValue::Bool(true));
    request(&mut rig, 3, "minimize");
    veq!(rig.comp.flag(3, "minimised"), Some(true), "no motion plays");
    request(&mut rig, 3, "unminimize");
    veq!(rig.comp.flag(3, "minimised"), Some(false));
}
