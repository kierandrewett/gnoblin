//! The compositor's check of a `shader` effect a plugin writes.
//!
//! An `effect` entry becomes a render pass in `gnoblin_render::tree_effects`, which this module does not repeat. What it
//! cannot do there is look at a shader's source: the source is compiled with the renderers' validator
//! (`gnoblin_render_frame::shader::user::validate`) and asked of the frame-cost watchdog, and both live above the scene
//! crate. [`ShaderWrites`] is that check, with the `compositor.user-shaders` setting.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use gnoblin_render::ShaderKey;
use gnoblin_render::tree_effects::ShaderCheck;
use gnoblin_render_frame::shader;
use gnoblin_render_frame::shader::watchdog::ShaderRefusals;

/// What a write of a `shader` entry is checked against besides the source: the `compositor.user-shaders` setting, and the sources the
/// frame-cost watchdog has refused for the session. The refusals are shared with the composer, so a source it refuses after the
/// plugin wrote it is refused the next time the plugin writes it.
///
/// The validator's verdict on a source is kept by the source's hash, so a plugin that writes the same program for every popup
/// pays for the parse once: parsing and validating WGSL takes milliseconds, on the plugin thread.
#[derive(Clone, Debug, Default)]
pub(super) struct ShaderWrites {
    accepted: bool,
    refusals: ShaderRefusals,
    verdicts: Arc<Mutex<Verdicts>>,
}

/// The most verdicts of each kind kept: a plugin can write sources without end, and the map is emptied when it is full.
const KEPT_VERDICTS: usize = 256;

/// The validator's answers by the hash of the source: for a `shader` (does it read the backdrop) and for a program pass (does it
/// read a second input).
#[derive(Debug, Default)]
struct Verdicts {
    shaders: BTreeMap<ShaderKey, Result<bool, String>>,
    passes: BTreeMap<ShaderKey, Result<bool, String>>,
}

impl Verdicts {
    /// The kept answer for `source` in `kind`, or `check`'s, which is then kept.
    fn of(
        kind: impl Fn(&mut Self) -> &mut BTreeMap<ShaderKey, Result<bool, String>>,
        this: &Mutex<Self>,
        source: &str,
        check: impl FnOnce(&str) -> Result<bool, String>,
    ) -> Result<bool, String> {
        let key = ShaderKey::of(source);
        if let Some(kept) = kind(&mut this.lock().unwrap_or_else(PoisonError::into_inner)).get(&key) {
            return kept.clone();
        }
        // The check runs outside the lock: another plugin thread's write is not held up by it.
        let answer = check(source);
        let mut held = this.lock().unwrap_or_else(PoisonError::into_inner);
        let map = kind(&mut held);
        if map.len() >= KEPT_VERDICTS {
            map.clear();
        }
        map.insert(key, answer.clone());
        answer
    }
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
        Verdicts::of(
            |verdicts| &mut verdicts.shaders,
            &self.verdicts,
            source,
            |source| {
                shader::user::validate(source)
                    .map(|checked| checked.backdrop())
                    .map_err(|error| error.to_string())
            },
        )
    }

    fn validate_pass(&self, source: &str) -> Result<bool, String> {
        Verdicts::of(
            |verdicts| &mut verdicts.passes,
            &self.verdicts,
            source,
            |source| {
                shader::program::validate(source)
                    .map(|checked| checked.second())
                    .map_err(|error| error.to_string())
            },
        )
    }
}

#[cfg(test)]
mod tests {
    //! The shader kind as the compositor checks it: the setting, the validator and the watchdog. The rest of the wire entry to
    //! pass mapping is tested beside it (`gnoblin_render::tree_effects`).

    use gnoblin_proto::tree::effect;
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

    /// A watchdog that has refused `source` for the session, and the writes that share its list.
    fn writes_refusing(source: &str) -> ShaderWrites {
        use gnoblin_render_frame::shader::watchdog::{DISABLE_FOR, Watchdog};
        use gnoblin_render_frame::shader::{
            FRAMES_OVER_BUDGET, SHADER_FRAME_BUDGET, STRIKES_TO_REFUSE, ShaderCost, ShaderReport,
        };
        let refusals = ShaderRefusals::default();
        let mut watchdog = Watchdog::new(refusals.clone());
        let key = ShaderKey::of(source);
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
        assert!(refusals.refuses(key), "the watchdog refused the source");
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

    #[test]
    fn a_source_is_validated_once_and_its_verdict_kept_for_every_later_write() {
        let writes = accepting();
        for _ in 0..3 {
            assert_eq!(writes.validate(TINT), Ok(false));
        }
        let broken = "fn effect(c: vec4<f32>) -> vec4<f32> { return nothing; }";
        let first = writes.validate(broken).expect_err("the source does not validate");
        assert_eq!(writes.validate(broken), Err(first), "a refusal is kept too");
        let held = writes.verdicts.lock().expect("the memo");
        assert_eq!(held.shaders.len(), 2, "one verdict for each distinct source");
        assert!(held.passes.is_empty(), "a program pass is kept apart from a shader");
    }

    /// What writing a blur program costs the plugin thread: the validator on every pass of a plan, the first time and then
    /// from the kept verdicts. A measurement: `cargo test --release -p gnoblin-compositor -- --ignored --nocapture blur_write`.
    #[test]
    #[ignore = "a measurement: run with --ignored in release"]
    fn blur_write_cost() {
        use std::time::Instant;
        for radius in [12.0, 100.0] {
            let filter = gnoblin_render::FilterParams {
                blur: radius,
                ..gnoblin_render::FilterParams::default()
            };
            let program = gnoblin_render_frame::effect::filter_program(&filter).expect("a blur");
            let sources: Vec<&str> = program.passes().iter().map(|pass| pass.source()).collect();
            let writes = accepting();
            let time = |writes: &ShaderWrites| {
                let started = Instant::now();
                for source in &sources {
                    writes.validate_pass(source).expect("a valid pass");
                }
                started.elapsed().as_secs_f64() * 1000.0
            };
            let unkept = {
                let started = Instant::now();
                for source in &sources {
                    shader::program::validate(source).expect("a valid pass");
                }
                started.elapsed().as_secs_f64() * 1000.0
            };
            let (first, second) = (time(&writes), time(&writes));
            println!(
                "radius {radius}: {} passes; every pass validated {unkept:.2} ms; through the memo, first write {first:.2} ms, next write {second:.3} ms",
                sources.len()
            );
        }
    }
}
