//! Bundled plugin `touchpad-gestures`: the swipes and pinches of its block in `config.kdl`, each running a command.
//!
//! ```kdl
//! touchpad-gestures {
//!     gesture "four-up" {
//!         gesture "swipe"
//!         fingers 4
//!         path {
//!             point 1 {
//!                 x 0
//!                 y 0
//!             }
//!             point 2 {
//!                 x 0
//!                 y -0.6
//!             }
//!         }
//!         command "fuzzel"
//!     }
//!     gesture "pinch-mute" {
//!         gesture "pinch"
//!         fingers 3
//!         direction "in"
//!         command "wpctl" "set-mute" "@DEFAULT_AUDIO_SINK@" "toggle"
//!     }
//! }
//! ```
//!
//! Each child of the block is one gesture, named by its first argument (or a `name` key): 1 to 64 letters, digits, `_` and
//! `-`. Each key is a child of the gesture or a property of its node.
//!
//! - `gesture`: `swipe` or `pinch`. `fingers`: 2 to 5. Both required.
//! - A swipe has a `path` of 2 to 16 points (`point 1 { x 0; y 0 }`), from `x 0`, `y 0`, each from -1 to 1 (`x` grows to the
//!   right, `y` downwards), moving at every point and ending away from the start; `tolerance` 0.05 to 0.5 (0.22) is how
//!   closely the fingers follow it, and `threshold` 16 to 240 (48) how far they go first.
//! - A pinch has `direction` `in` or `out`, and `threshold` 0.05 to 0.5 (0.12): how much the fingers' spread changes.
//! - `command`: the program and its arguments, run directly. As a child each string is one argument as written; as a property
//!   the one string is split into words by the shell's rules (no shell runs).
//!
//! The plugin claims each gesture's kind and finger count on the seat, so the compositor gives it that gesture from begin to
//! end and to no client, and checks the movement with [`gnoblin_input::GestureRouter`] when the fingers lift: a matching
//! movement runs the command. Nothing runs while the session is locked: the compositor gives no claim a gesture then. Two
//! gestures of one kind and finger count would compete for one movement, so the second is left out. A gesture with a mistake
//! is logged with its file and line and left out; the others are claimed. The plugin has no `on_config` callback, so a save of
//! the block reloads it. Turn every gesture off with `touchpad-gestures false`.

use gnoblin::config::{Key, Node, Problem};
use gnoblin::input::{DragPhase, GestureKind as Claim};
use gnoblin::{Gnoblin, Host, LogLevel};
use gnoblin_input::gesture::MAX_PATH_POINTS;
use gnoblin_input::{
    CancelReason, GestureBinding, GestureEvent, GestureKind, GestureLock, GesturePath, GestureRoute, GestureRouter,
    GestureSpec, PinchDirection, Tick,
};

/// The keys of one gesture.
const KEYS: &[&str] = &[
    "name",
    "gesture",
    "fingers",
    "direction",
    "path",
    "command",
    "threshold",
    "tolerance",
];

/// Keeps the value of `found`, or puts its problem in `problems`.
fn take<T>(found: Result<T, Problem>, problems: &mut Vec<Problem>) -> Option<T> {
    found.map_or_else(
        |problem| {
            problems.push(problem);
            None
        },
        Some,
    )
}

/// The key `name` of `node`, read by `read`; a problem of either goes to `problems`.
fn key<T>(
    node: &Node,
    name: &str,
    problems: &mut Vec<Problem>,
    read: impl FnOnce(&Key<'_>) -> Result<T, Problem>,
) -> Option<T> {
    let found = take(node.key(name), problems).flatten()?;
    take(read(&found), problems)
}

/// The name of the gesture `node`: its first argument, or its `name` key.
fn name_of(node: &Node, problems: &mut Vec<Problem>) -> Option<String> {
    let argument = match node.args() {
        [] => None,
        [value] => match (value.as_str(), value.as_int()) {
            (Some(text), _) => Some(text.to_owned()),
            (None, Some(number)) => Some(number.to_string()),
            (None, None) => {
                problems.push(node.problem(format!("a gesture is named by a string, not {}", value.kind())));
                return None;
            }
        },
        _ => {
            problems.push(node.problem("a gesture has one name: write `gesture \"NAME\" { … }`"));
            return None;
        }
    };
    let keyed = key(node, "name", problems, |found| found.string());
    match (argument, keyed) {
        (Some(_), Some(_)) => {
            problems.push(node.problem("the gesture's name is written twice, after the node and as `name`; write one"));
            None
        }
        (Some(name), None) | (None, Some(name)) => Some(name),
        (None, None) => {
            problems.push(node.problem("a gesture needs a name: write `gesture \"NAME\" { … }`"));
            None
        }
    }
}

/// The points of the `path` key: `path { point 1 { x 0; y 0 } … }`.
fn path_of(path: &Key<'_>, problems: &mut Vec<Problem>) -> Option<Vec<(f64, f64)>> {
    let Key::Child(block) = path else {
        problems.push(path.problem("`path` is a block of points: `path { point 1 { x 0; y 0 } … }`"));
        return None;
    };
    let mut points = Vec::new();
    let mut whole = true;
    for point in block.children() {
        let before = problems.len();
        problems.extend(point.unknown_keys(&["x", "y"]));
        let mut coordinate = |axis: &str| {
            let found = match point.key(axis) {
                Ok(Some(found)) => found,
                Ok(None) => {
                    problems.push(point.problem(format!("a point needs `{axis}`, a number from -1 to 1")));
                    return None;
                }
                Err(problem) => {
                    problems.push(problem);
                    return None;
                }
            };
            match take(found.float(), problems) {
                Some(value) if (-1.0..=1.0).contains(&value) => Some(value),
                Some(value) => {
                    problems.push(found.problem(format!("`{axis}` is a number from -1 to 1, not {value}")));
                    None
                }
                None => None,
            }
        };
        let (x, y) = (coordinate("x"), coordinate("y"));
        match x.zip(y) {
            Some(xy) if problems.len() == before => points.push(xy),
            _ => whole = false,
        }
    }
    whole.then_some(points)
}

/// Whether a swipe path starts at the origin, moves at every point and ends away from it.
fn shaped(points: &[(f64, f64)]) -> bool {
    points.first() == Some(&(0.0, 0.0))
        && points.windows(2).all(|pair| pair[0] != pair[1])
        && points.last().is_some_and(|last| *last != (0.0, 0.0))
}

/// Reads the gesture `node` into the router's loose spec, or says everything that is wrong with it.
fn read(node: &Node) -> Result<GestureSpec, Vec<Problem>> {
    let mut problems = node.unknown_keys(KEYS);
    let name = name_of(node, &mut problems);
    let shown = name.clone().unwrap_or_else(|| node.name().to_owned());
    let kind = key(node, "gesture", &mut problems, |found| match found.string()?.as_str() {
        "swipe" => Ok(GestureKind::Swipe),
        "pinch" => Ok(GestureKind::Pinch),
        other => Err(found.problem(format!("`gesture` is swipe or pinch, not {other:?}"))),
    });
    let fingers = key(node, "fingers", &mut problems, |found| {
        let count = found.int()?;
        u8::try_from(count)
            .ok()
            .filter(|count| (2..=5).contains(count))
            .ok_or_else(|| found.problem(format!("`fingers` is a finger count from 2 to 5, not {count}")))
    });
    let direction = key(node, "direction", &mut problems, |found| {
        match found.string()?.as_str() {
            "in" => Ok(PinchDirection::In),
            "out" => Ok(PinchDirection::Out),
            other => Err(found.problem(format!("`direction` is in or out, not {other:?}"))),
        }
    });
    let path_key = take(node.key("path"), &mut problems).flatten();
    let path = path_key.as_ref().and_then(|found| path_of(found, &mut problems));
    let command = key(node, "command", &mut problems, |found| match found.words() {
        Ok(words) if !words[0].is_empty() => Ok(words),
        Ok(_) => Err(found.problem("the first word of `command` names the program, and is empty")),
        Err(problem) => Err(problem),
    });
    let threshold = key(node, "threshold", &mut problems, |found| found.float());
    let tolerance = key(node, "tolerance", &mut problems, |found| found.float());
    match kind {
        Some(GestureKind::Swipe) => {
            if direction.is_some() {
                problems.push(node.problem(format!("the swipe `{shown}` takes a path and no direction")));
            }
            match &path {
                Some(points) if (2..=16).contains(&points.len()) && !shaped(points) => {
                    problems.push(node.problem(format!(
                        "the path of `{shown}` starts at x 0, y 0, moves at every point and ends away from the start"
                    )));
                }
                Some(_) => {}
                None if path_key.is_none() => {
                    problems.push(node.problem(format!("the swipe `{shown}` needs a path of 2 to 16 points")));
                }
                None => {}
            }
        }
        Some(GestureKind::Pinch) => {
            if path_key.is_some() {
                problems.push(node.problem(format!("the pinch `{shown}` takes a direction and no path")));
            }
            if tolerance.is_some() {
                problems.push(node.problem(format!(
                    "the pinch `{shown}` has a tolerance, which applies only to a swipe's path"
                )));
            }
        }
        // `gesture` reads only swipe or pinch, and a hold is never bindable (GestureSpec::validate).
        Some(GestureKind::Hold) | None => {}
    }
    if command.is_none() && node.key("command").ok().flatten().is_none() {
        problems.push(node.problem(format!("the gesture `{shown}` runs nothing: add a `command`")));
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    Ok(GestureSpec {
        name: shown,
        gesture: kind,
        fingers,
        path,
        direction,
        tolerance,
        threshold,
        command,
    })
}

/// Where a claimed gesture is: the movement so far, as the compositor delivers it (each step since the begin).
struct Flight {
    path: Vec<(f64, f64)>,
    at: (f64, f64),
    travel: f64,
    scale: f64,
}

/// One gesture's claim: its binding in a router of its own, and the gesture in flight.
struct Tracker {
    router: GestureRouter,
    kind: GestureKind,
    fingers: u8,
    flight: Option<Flight>,
}

impl Tracker {
    fn new(binding: GestureBinding) -> Self {
        let (kind, fingers) = (binding.kind(), binding.fingers());
        Self {
            router: GestureRouter::new(vec![binding]).expect("one binding never conflicts with itself"),
            kind,
            fingers,
            flight: None,
        }
    }

    /// Takes one step of the claimed gesture, `(dx, dy)` and `scale` measured since its begin, and returns the binding's
    /// command when the gesture ended with a movement that matches it.
    fn step(&mut self, phase: DragPhase, dx: f64, dy: f64, scale: f64) -> Option<&[String]> {
        let (tick, kind, fingers) = (Tick::new(0), self.kind, self.fingers);
        let event = match phase {
            DragPhase::Start => {
                self.flight = Some(Flight {
                    path: vec![(0.0, 0.0)],
                    at: (0.0, 0.0),
                    travel: 0.0,
                    scale: 1.0,
                });
                GestureEvent::Begin {
                    tick,
                    kind,
                    fingers,
                    edge: None,
                }
            }
            DragPhase::Update => {
                let flight = self.flight.as_mut()?;
                let moved = (dx - flight.at.0, dy - flight.at.1);
                flight.at = (dx, dy);
                flight.travel += moved.0.hypot(moved.1);
                flight.scale = scale;
                if flight.path.len() < MAX_PATH_POINTS {
                    flight.path.push((dx, dy));
                }
                GestureEvent::Update {
                    tick,
                    kind,
                    fingers,
                    edge: None,
                    dx: moved.0,
                    dy: moved.1,
                    scale,
                    angle_delta: 0.0,
                }
            }
            DragPhase::End => {
                let flight = self.flight.take()?;
                GestureEvent::End {
                    tick,
                    kind,
                    fingers,
                    edge: None,
                    path: GesturePath::from_points(flight.path),
                    travel: flight.travel,
                    scale,
                    duration: 0,
                }
            }
            DragPhase::Cancel => {
                self.flight = None;
                GestureEvent::Cancel {
                    tick,
                    kind,
                    fingers,
                    reason: CancelReason::Cancelled,
                }
            }
        };
        // The compositor gives a claim no gesture while the session is locked, so every step here is of an unlocked session.
        match self.router.observe(&event, GestureLock::Unlocked) {
            GestureRoute::Fired { binding } => self.router.binding(binding).map(GestureBinding::command),
            _ => None,
        }
    }
}

/// Runs the command of the gesture `name`.
fn run(h: &Host, name: &str, argv: &[String]) {
    if let Some((program, args)) = argv.split_first()
        && let Err(error) = h.spawn_with(program, args)
    {
        h.log_at(
            LogLevel::Warn,
            &format!("the gesture {name}'s command did not start: {error}"),
        );
    }
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let h = g.host();
    let block = g.config()?;
    let mut names: Vec<String> = Vec::new();
    let mut taken: Vec<(GestureKind, u8, String)> = Vec::new();
    for node in block.nodes() {
        let spec = match read(node) {
            Ok(spec) => spec,
            Err(problems) => {
                for problem in &problems {
                    g.report_config(problem);
                }
                continue;
            }
        };
        let name = spec.name.clone();
        if names.contains(&name) {
            g.report_config(&node.problem(format!(
                "the gesture `{name}` is written twice; the first one is claimed"
            )));
            continue;
        }
        names.push(name.clone());
        let binding = match spec.validate() {
            Ok(binding) => binding,
            Err(error) => {
                g.report_config(&node.problem(format!("the gesture `{name}`: {error}")));
                continue;
            }
        };
        let (kind, fingers) = (binding.kind(), binding.fingers());
        if let Some((_, _, first)) = taken
            .iter()
            .find(|(other, count, _)| *other == kind && *count == fingers)
        {
            g.report_config(&node.problem(format!(
                "the gesture `{name}` claims the same {fingers}-finger {} as `{first}`: they would compete for one \
                 movement, so `{first}` is claimed and `{name}` is not",
                kind.as_str()
            )));
            continue;
        }
        let claim = match kind {
            GestureKind::Swipe => Claim::Swipe,
            GestureKind::Pinch => Claim::Pinch,
            GestureKind::Hold => Claim::Hold,
        };
        let mut tracker = Tracker::new(binding);
        let fires = name.clone();
        match h.bind_gesture(claim, fingers, move |h, step| {
            if let Some(argv) = tracker.step(step.phase, step.dx, step.dy, step.scale) {
                run(h, &fires, argv);
            }
        }) {
            Ok(_) => taken.push((kind, fingers, name)),
            Err(error) => g.report_config(&node.problem(format!(
                "the gesture `{name}` cannot claim the {fingers}-finger {}: {error}",
                kind.as_str()
            ))),
        }
    }
    g.log(&format!("touchpad-gestures: {} bound", taken.len()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A validated binding of `kind` with `fingers`, a swipe along `path` or a pinch `direction`.
    fn binding(kind: GestureKind, path: Option<Vec<(f64, f64)>>, direction: Option<PinchDirection>) -> GestureBinding {
        GestureSpec {
            name: "test".to_owned(),
            gesture: Some(kind),
            fingers: Some(3),
            path,
            direction,
            tolerance: Some(0.5),
            threshold: None,
            command: Some(vec!["kgx".to_owned()]),
        }
        .validate()
        .expect("the test binding validates")
    }

    fn swipe_right() -> Tracker {
        Tracker::new(binding(GestureKind::Swipe, Some(vec![(0.0, 0.0), (1.0, 0.0)]), None))
    }

    /// Plays the steps as the compositor delivers a claimed gesture (each since the begin) and returns what fired.
    fn play(tracker: &mut Tracker, steps: &[(DragPhase, f64, f64, f64)]) -> Vec<Vec<String>> {
        steps
            .iter()
            .filter_map(|&(phase, dx, dy, scale)| tracker.step(phase, dx, dy, scale).map(<[String]>::to_vec))
            .collect()
    }

    /// A swipe of four moves of `step` to the right, then its end or cancel, as the compositor delivers it.
    fn swipe(step: (f64, f64), end: DragPhase) -> Vec<(DragPhase, f64, f64, f64)> {
        let mut steps = vec![(DragPhase::Start, 0.0, 0.0, 1.0)];
        for count in 1..=4 {
            let at = f64::from(count);
            steps.push((DragPhase::Update, step.0 * at, step.1 * at, 1.0));
        }
        steps.push((end, step.0 * 4.0, step.1 * 4.0, 1.0));
        steps
    }

    #[test]
    fn a_swipe_that_follows_the_path_runs_the_command_once_the_fingers_lift() {
        let mut tracker = swipe_right();
        assert_eq!(
            play(&mut tracker, &swipe((120.0, 0.0), DragPhase::End)),
            [vec!["kgx".to_owned()]]
        );
    }

    #[test]
    fn a_cancelled_swipe_runs_nothing() {
        let mut tracker = swipe_right();
        assert!(play(&mut tracker, &swipe((120.0, 0.0), DragPhase::Cancel)).is_empty());
    }

    #[test]
    fn a_swipe_the_other_way_runs_nothing() {
        let mut tracker = swipe_right();
        assert!(play(&mut tracker, &swipe((0.0, -120.0), DragPhase::End)).is_empty());
    }

    #[test]
    fn a_swipe_shorter_than_the_threshold_runs_nothing() {
        let mut tracker = swipe_right();
        assert!(play(&mut tracker, &swipe((10.0, 0.0), DragPhase::End)).is_empty());
    }

    #[test]
    fn the_next_swipe_starts_afresh() {
        let mut tracker = swipe_right();
        play(&mut tracker, &swipe((0.0, -120.0), DragPhase::End));
        assert_eq!(play(&mut tracker, &swipe((120.0, 0.0), DragPhase::End)).len(), 1);
    }

    #[test]
    fn a_pinch_runs_only_the_way_it_names() {
        let pinch = |scale: f64| {
            vec![
                (DragPhase::Start, 0.0, 0.0, 1.0),
                (DragPhase::Update, 0.0, 0.0, scale),
                (DragPhase::End, 0.0, 0.0, scale),
            ]
        };
        let mut out = Tracker::new(binding(GestureKind::Pinch, None, Some(PinchDirection::Out)));
        assert_eq!(play(&mut out, &pinch(1.5)).len(), 1, "a spread runs the `out` pinch");
        assert!(play(&mut out, &pinch(0.6)).is_empty(), "a gather does not");
    }

    #[test]
    fn a_step_with_no_begin_runs_nothing() {
        let mut tracker = swipe_right();
        assert!(
            play(
                &mut tracker,
                &[(DragPhase::Update, 120.0, 0.0, 1.0), (DragPhase::End, 480.0, 0.0, 1.0)]
            )
            .is_empty()
        );
    }

    #[test]
    fn a_path_must_start_at_the_origin_move_and_end_away_from_it() {
        assert!(shaped(&[(0.0, 0.0), (1.0, 0.0)]));
        assert!(!shaped(&[(0.5, 0.0), (1.0, 0.0)]), "it starts away from the origin");
        assert!(!shaped(&[(0.0, 0.0), (0.0, 0.0), (1.0, 0.0)]), "it stands still");
        assert!(!shaped(&[(0.0, 0.0), (1.0, 0.0), (0.0, 0.0)]), "it ends at the start");
    }
}
