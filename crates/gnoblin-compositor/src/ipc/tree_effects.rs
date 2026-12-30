//! The compositor's check of a `shader` effect a plugin writes.
//!
//! An `effect` entry becomes a render pass in `gnoblin_render::tree_effects`, which this module does not repeat. What it
//! cannot do there is look at a shader's source: the source is compiled with the renderers' validator
//! (`gnoblin_render_frame::shader::user::validate`) and asked of the frame-cost watchdog, and both live above the scene
//! crate. [`ShaderWrites`] is that check, with the `compositor.user-shaders` setting.
//!
//! Compiling a source costs milliseconds (`naga` parses and validates the wrapped WGSL), and a plugin writes the same sources
//! again with every transaction that sets an `effects` list: a blur program is rewritten for each window and popup. The
//! validator's answer for a source is kept, bounded, so a source is compiled once.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use gnoblin_render::ShaderKey;
use gnoblin_render::tree_effects::ShaderCheck;
use gnoblin_render_frame::shader;
use gnoblin_render_frame::shader::watchdog::ShaderRefusals;

/// What a write of a `shader` entry is checked against besides the source: the `compositor.user-shaders` setting, and the sources the
/// frame-cost watchdog has refused for the session. The refusals are shared with the composer, so a source it refuses after the
/// plugin wrote it is refused the next time the plugin writes it. Clones share the answers the validator gave.
#[derive(Clone, Debug, Default)]
pub(super) struct ShaderWrites {
    accepted: bool,
    refusals: ShaderRefusals,
    validated: Arc<Mutex<Validated>>,
}

impl ShaderWrites {
    /// Whether a `shader` entry is accepted at all: the setting.
    pub(super) fn accepted(mut self, accepted: bool) -> Self {
        self.accepted = accepted;
        self
    }

    /// The list of refused sources to ask.
    pub(super) fn refusing(mut self, refusals: ShaderRefusals) -> Self {
        self.refusals = refusals;
        self
    }
}

impl ShaderCheck for ShaderWrites {
    fn accepts_shaders(&self) -> bool {
        self.accepted
    }

    /// Before the source is compiled: a source the watchdog refused costs nothing but this hash.
    fn refused(&self, source: &str) -> Option<String> {
        let key = ShaderKey::of(source);
        self.refusals.refuses(key).then(|| {
            format!(
                "this shader source (hash {:016x}) was switched off after repeated frames over budget and is refused for the rest of the session",
                key.get()
            )
        })
    }

    /// A program is refused by its key, the hash of its passes, which the watchdog strikes as one.
    fn refused_key(&self, key: ShaderKey) -> Option<String> {
        self.refusals.refuses(key).then(|| {
            format!(
                "this program (hash {:016x}) was switched off after repeated frames over budget and is refused for the rest of the session",
                key.get()
            )
        })
    }

    fn validate(&self, source: &str) -> Result<bool, String> {
        self.validated(Kind::Shader, source, |source| {
            shader::user::validate(source)
                .map(|checked| checked.backdrop())
                .map_err(|error| error.to_string())
        })
    }

    fn validate_pass(&self, source: &str) -> Result<bool, String> {
        self.validated(Kind::Pass, source, |source| {
            shader::program::validate(source)
                .map(|checked| checked.second())
                .map_err(|error| error.to_string())
        })
    }
}

impl ShaderWrites {
    /// The answer of `validate` for `source` under `kind`: the one kept from an earlier write of the same source, or else
    /// the validator's, which is then kept. The validator runs outside the lock.
    fn validated(
        &self,
        kind: Kind,
        source: &str,
        validate: impl FnOnce(&str) -> Result<bool, String>,
    ) -> Result<bool, String> {
        let key = ShaderKey::of(source);
        let kept = lock(&self.validated).recall(kind, key, source);
        kept.unwrap_or_else(|| {
            let answer = validate(source);
            lock(&self.validated).keep(kind, key, source, answer.clone());
            answer
        })
    }
}

fn lock(validated: &Mutex<Validated>) -> std::sync::MutexGuard<'_, Validated> {
    validated.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The most sources whose answer is kept. A plugin that writes a new source for every window (a blur masked to the window's
/// region) fills it and evicts the sources it has not written for longest; the sources are at most 16 KiB each.
const KEPT_ANSWERS: usize = 256;

/// Which validator a source went through: a source that is a valid shader may not be a valid program pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Kind {
    Shader,
    Pass,
}

/// One kept answer. The source is kept to compare with, because the key is a 64-bit hash: a write that collides with another
/// source is validated, never given that source's answer.
#[derive(Debug)]
struct Answer {
    source: Box<str>,
    answer: Result<bool, String>,
    used: u64,
}

/// What the validator said about the sources written so far, least recently written evicted first: whether the source reads
/// the backdrop (or a program pass its second input), or the refusal with its line and column.
#[derive(Debug, Default)]
struct Validated {
    answers: HashMap<(Kind, ShaderKey), Answer>,
    /// Counts writes, to find the least recent.
    clock: u64,
    /// How many times the validator ran, for a test that a write of a kept source does not run it.
    #[cfg(test)]
    runs: usize,
}

impl Validated {
    /// The answer kept for `source`, which counts as written now.
    fn recall(&mut self, kind: Kind, key: ShaderKey, source: &str) -> Option<Result<bool, String>> {
        self.clock += 1;
        let entry = self.answers.get_mut(&(kind, key))?;
        (entry.source.as_ref() == source).then(|| {
            entry.used = self.clock;
            entry.answer.clone()
        })
    }

    /// Keeps `answer` for `source`, dropping the least recently written source when the most is held.
    fn keep(&mut self, kind: Kind, key: ShaderKey, source: &str, answer: Result<bool, String>) {
        #[cfg(test)]
        {
            self.runs += 1;
        }
        self.clock += 1;
        if self.answers.len() >= KEPT_ANSWERS && !self.answers.contains_key(&(kind, key)) {
            let oldest = self
                .answers
                .iter()
                .min_by_key(|(_, kept)| kept.used)
                .map(|(key, _)| *key);
            if let Some(oldest) = oldest {
                self.answers.remove(&oldest);
            }
        }
        self.answers.insert(
            (kind, key),
            Answer {
                source: source.into(),
                answer,
                used: self.clock,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    //! The shader kind as the compositor checks it: the setting, the validator and the watchdog. The rest of the wire entry to
    //! pass mapping is tested beside it (`gnoblin_render::tree_effects`).

    use gnoblin_proto::tree::{effect, effect_pass};
    use gnoblin_render::Pass;
    use gnoblin_render::tree_effects::{pass_from_wire, wire_from_pass};

    use super::*;

    /// A session with user shaders on and nothing refused.
    fn accepting() -> ShaderWrites {
        ShaderWrites::default().accepted(true)
    }

    const TINT: &str =
        "fn effect(c: vec4<f32>, uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {\n    return c * p[0];\n}\n";

    fn shader(source: &str, params: &[f64]) -> effect::Properties {
        effect::Properties {
            kind: "shader".to_owned(),
            source: source.to_owned(),
            params: params.to_vec(),
            ..effect::Properties::default()
        }
    }

    #[test]
    fn a_shader_is_refused_while_user_shaders_are_off_and_the_reason_points_at_a_canvas() {
        let reason = pass_from_wire(&shader(TINT, &[0.5]), &ShaderWrites::default()).expect_err("the setting is off");
        assert!(reason.contains("compositor.user-shaders"), "{reason}");
        assert!(reason.contains("Canvas"), "{reason}");
    }

    #[test]
    fn a_valid_shader_is_a_pass_with_its_source_params_and_backdrop_flag() {
        let Ok(Pass::Shader(held)) = pass_from_wire(&shader(TINT, &[0.5, 2.0]), &accepting()) else {
            panic!("a valid shader maps to a shader pass");
        };
        assert_eq!(held.source(), TINT);
        assert_eq!(held.params(), &[0.5, 2.0]);
        assert!(!held.backdrop(), "the tint reads no backdrop");
        let blur =
            "fn effect(c: vec4<f32>, uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> { return backdrop(uv); }";
        let Ok(Pass::Shader(held)) = pass_from_wire(&shader(blur, &[]), &accepting()) else {
            panic!("a valid shader maps to a shader pass");
        };
        assert!(held.backdrop(), "the validator found the call");
    }

    #[test]
    fn a_shader_the_validator_refuses_is_refused_with_its_line_and_column() {
        let source = "fn effect(c: vec4<f32>, uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {\n    var a = 0.0;\n    loop {\n        a = a + 1.0;\n        if a > 3.0 { break; }\n    }\n    return c * a;\n}\n";
        let reason = pass_from_wire(&shader(source, &[]), &accepting()).expect_err("a loop is refused");
        assert!(reason.contains("line 3, column 5"), "{reason}");
    }

    #[test]
    fn a_shader_with_too_many_or_unusable_params_is_refused() {
        let reason = pass_from_wire(&shader(TINT, &[0.0; 9]), &accepting()).expect_err("nine params");
        assert!(reason.contains("params"), "{reason}");
        assert!(pass_from_wire(&shader(TINT, &[f64::NAN]), &accepting()).is_err());
        assert!(
            pass_from_wire(&shader(TINT, &[1e300]), &accepting()).is_err(),
            "a value a float cannot hold"
        );
        assert!(
            pass_from_wire(&shader(TINT, &[0.0; 8]), &accepting()).is_ok(),
            "eight is the cap"
        );
    }

    #[test]
    fn a_shader_echoes_as_the_entry_that_makes_it() {
        let held = pass_from_wire(&shader(TINT, &[0.5, 2.0]), &accepting()).expect("a shader");
        let echoed = wire_from_pass(&held);
        assert_eq!(echoed.kind, "shader");
        assert_eq!(echoed.source, TINT);
        assert_eq!(echoed.params, [0.5, 2.0]);
        assert_eq!(
            pass_from_wire(&echoed, &accepting()),
            Ok(held),
            "the echo sets back to the same pass"
        );
    }

    /// Has the watchdog refuse `key` for the session, as it does after repeated frames over budget.
    fn strike(refusals: &ShaderRefusals, key: ShaderKey) {
        use gnoblin_render_frame::shader::watchdog::{DISABLE_FOR, Watchdog};
        use gnoblin_render_frame::shader::{
            FRAMES_OVER_BUDGET, SHADER_FRAME_BUDGET, STRIKES_TO_REFUSE, ShaderCost, ShaderReport,
        };
        let mut watchdog = Watchdog::new(refusals.clone());
        let slow = ShaderReport {
            costs: vec![ShaderCost {
                key,
                elapsed: SHADER_FRAME_BUDGET * 2,
            }],
            ..ShaderReport::default()
        };
        let mut now = std::time::Duration::ZERO;
        for _ in 0..STRIKES_TO_REFUSE {
            for _ in 0..FRAMES_OVER_BUDGET {
                watchdog.observe(now, &[key], &slow);
            }
            now += DISABLE_FOR;
        }
        assert!(refusals.refuses(key), "the watchdog refused the key");
    }

    /// A watchdog that has refused `source` for the session, and the writes that share its list.
    fn writes_refusing(source: &str) -> ShaderWrites {
        let refusals = ShaderRefusals::default();
        strike(&refusals, ShaderKey::of(source));
        ShaderWrites::default().accepted(true).refusing(refusals)
    }

    #[test]
    fn a_source_the_watchdog_refused_is_refused_at_write_before_it_is_validated() {
        let writes = writes_refusing(TINT);
        let reason = pass_from_wire(&shader(TINT, &[0.5]), &writes).expect_err("the source is refused for the session");
        assert!(reason.contains("refused for the rest of the session"), "{reason}");
        // Params do not make another program: the same source with other params is the same refusal.
        assert!(pass_from_wire(&shader(TINT, &[9.0, 1.0]), &writes).is_err());
        // Another source is a different hash and still writes.
        let other =
            "fn effect(c: vec4<f32>, uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {\n    return c;\n}\n";
        assert!(pass_from_wire(&shader(other, &[]), &writes).is_ok());
        // A refused source that would not validate is refused for the refusal, so the hash is all that was looked at.
        let broken =
            "fn effect(c: vec4<f32>, uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {\n    loop { }\n}\n";
        let writes = writes_refusing(broken);
        let reason = pass_from_wire(&shader(broken, &[]), &writes).expect_err("refused");
        assert!(reason.contains("refused for the rest of the session"), "{reason}");
    }

    impl ShaderWrites {
        /// How many times the validator has run.
        fn validator_runs(&self) -> usize {
            lock(&self.validated).runs
        }

        /// How many answers are kept.
        fn kept_answers(&self) -> usize {
            lock(&self.validated).answers.len()
        }
    }

    const COPY: &str =
        "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {\n    return first(uv) * p[0];\n}\n";
    const HALVED: &str =
        "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {\n    return first(uv) * 0.5;\n}\n";
    const LOOPING_PASS: &str = "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {\n    loop { }\n}\n";

    /// A program of `sources`, each pass reading the one before it (the first reads the backdrop).
    fn program(sources: &[&str]) -> effect::Properties {
        effect::Properties {
            kind: "program".to_owned(),
            program: sources
                .iter()
                .enumerate()
                .map(|(index, source)| effect_pass::Properties {
                    source: (*source).to_owned(),
                    first: if index == 0 {
                        "backdrop".to_owned()
                    } else {
                        format!("pass:{}", index - 1)
                    },
                    downscale: 1,
                    ..effect_pass::Properties::default()
                })
                .collect(),
            pad: 4.0,
            ..effect::Properties::default()
        }
    }

    #[test]
    fn a_shader_written_again_is_not_validated_again_and_a_changed_source_is() {
        let writes = accepting();
        let first = pass_from_wire(&shader(TINT, &[0.5]), &writes).expect("a valid shader");
        assert_eq!(writes.validator_runs(), 1);
        assert_eq!(pass_from_wire(&shader(TINT, &[0.5]), &writes), Ok(first));
        // Params do not make another source.
        pass_from_wire(&shader(TINT, &[2.0]), &writes).expect("the same source with other params");
        assert_eq!(writes.validator_runs(), 1, "the same source was written three times");
        let changed = TINT.replace("p[0]", "p[1]");
        pass_from_wire(&shader(&changed, &[]), &writes).expect("a changed source");
        assert_eq!(writes.validator_runs(), 2, "a changed source is validated");
        // What the validator learned is what a kept answer says: the backdrop flag is not lost.
        let blur =
            "fn effect(c: vec4<f32>, uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> { return backdrop(uv); }";
        for _ in 0..2 {
            let Ok(Pass::Shader(held)) = pass_from_wire(&shader(blur, &[]), &writes) else {
                panic!("a valid shader maps to a shader pass");
            };
            assert!(held.backdrop());
        }
        assert_eq!(writes.validator_runs(), 3);
    }

    #[test]
    fn a_program_written_again_is_not_validated_again_and_a_source_repeated_in_it_is_validated_once() {
        let writes = accepting();
        let blur = program(&[COPY, HALVED, HALVED]);
        let first = pass_from_wire(&blur, &writes).expect("a valid program");
        assert_eq!(writes.validator_runs(), 2, "three passes, two sources");
        assert_eq!(pass_from_wire(&blur, &writes), Ok(first));
        assert_eq!(writes.validator_runs(), 2, "the second write validated nothing");
        pass_from_wire(&program(&[COPY, HALVED, COPY]), &writes).expect("the same sources in another order");
        assert_eq!(writes.validator_runs(), 2);
        let changed = HALVED.replace("0.5", "0.25");
        pass_from_wire(&program(&[COPY, HALVED, changed.as_str()]), &writes).expect("a changed pass");
        assert_eq!(writes.validator_runs(), 3, "only the changed source was validated");
    }

    #[test]
    fn a_source_is_kept_for_the_validator_it_went_through() {
        let writes = accepting();
        // `TINT` is a valid shader and not a valid pass: its kept answer as a shader says nothing about a pass.
        pass_from_wire(&shader(TINT, &[]), &writes).expect("a valid shader");
        let reason = pass_from_wire(&program(&[TINT]), &writes).expect_err("a shader is not a pass");
        assert!(reason.starts_with("pass 0: "), "{reason}");
        assert_eq!(writes.validator_runs(), 2);
        assert_eq!(pass_from_wire(&program(&[TINT]), &writes), Err(reason));
        assert_eq!(writes.validator_runs(), 2);
    }

    #[test]
    fn a_refusal_is_kept_and_reported_the_same_each_time() {
        let writes = accepting();
        let looping = "fn effect(c: vec4<f32>, uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {\n    var a = 0.0;\n    loop {\n        a = a + 1.0;\n        if a > 3.0 { break; }\n    }\n    return c * a;\n}\n";
        let first = pass_from_wire(&shader(looping, &[]), &writes).expect_err("a loop is refused");
        assert!(first.contains("line 3, column 5"), "{first}");
        assert_eq!(pass_from_wire(&shader(looping, &[]), &writes), Err(first));
        assert_eq!(writes.validator_runs(), 1, "the refusal was not worked out again");

        let first = pass_from_wire(&program(&[COPY, LOOPING_PASS]), &writes).expect_err("a loop is refused");
        assert!(first.starts_with("pass 1: "), "{first}");
        assert_eq!(pass_from_wire(&program(&[COPY, LOOPING_PASS]), &writes), Err(first));
        assert_eq!(
            writes.validator_runs(),
            3,
            "the pass that validates and the refused one, once each"
        );
    }

    #[test]
    fn the_kept_answers_are_bounded_and_the_source_written_longest_ago_goes_first() {
        let writes = accepting();
        let source = |n: usize| format!("{TINT}// {n}\n");
        let write = |n: usize| pass_from_wire(&shader(&source(n), &[]), &writes).expect("a valid shader");
        for n in 0..KEPT_ANSWERS {
            write(n);
        }
        assert_eq!(
            (writes.validator_runs(), writes.kept_answers()),
            (KEPT_ANSWERS, KEPT_ANSWERS)
        );
        // Writing the first source again makes the second the one written longest ago.
        write(0);
        write(KEPT_ANSWERS);
        assert_eq!(
            writes.validator_runs(),
            KEPT_ANSWERS + 1,
            "the first source was kept, the new one run"
        );
        assert_eq!(writes.kept_answers(), KEPT_ANSWERS, "the most is held");
        write(0);
        assert_eq!(
            writes.validator_runs(),
            KEPT_ANSWERS + 1,
            "the source written again is still kept"
        );
        write(1);
        assert_eq!(
            writes.validator_runs(),
            KEPT_ANSWERS + 2,
            "the source written longest ago was dropped"
        );
        // A plugin that makes a new source for every write does not grow the list.
        for n in KEPT_ANSWERS + 1..KEPT_ANSWERS * 4 {
            write(n);
        }
        assert_eq!(writes.kept_answers(), KEPT_ANSWERS);
    }

    #[test]
    fn a_kept_source_the_watchdog_refuses_later_is_refused_at_the_next_write() {
        let refusals = ShaderRefusals::default();
        let writes = accepting().refusing(refusals.clone());
        pass_from_wire(&shader(TINT, &[]), &writes).expect("a valid shader");
        let blur = program(&[COPY, HALVED]);
        let Ok(Pass::Program(held)) = pass_from_wire(&blur, &writes) else {
            panic!("a valid program");
        };
        let runs = writes.validator_runs();

        strike(&refusals, ShaderKey::of(TINT));
        let reason = pass_from_wire(&shader(TINT, &[]), &writes).expect_err("the shader is refused for the session");
        assert!(reason.contains("refused for the rest of the session"), "{reason}");
        strike(&refusals, held.key());
        let reason = pass_from_wire(&blur, &writes).expect_err("the program is refused for the session");
        assert!(reason.contains("this program"), "{reason}");
        assert!(reason.contains("refused for the rest of the session"), "{reason}");
        assert_eq!(writes.validator_runs(), runs, "a refusal does not run the validator");
        // Another program is not refused with it.
        pass_from_wire(&program(&[HALVED, COPY]), &writes).expect("a program the watchdog has not refused");
    }
}
